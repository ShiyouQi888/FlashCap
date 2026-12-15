//! 录屏文件索引与回收站。
//!
//! 负责索引本应用录制的 MP4/GIF 文件、扫描默认保存目录中已有的录屏，并提供
//! 「移入回收站 / 还原 / 彻底删除 / 清空回收站」等文件管理能力。
//!
//! 持久化布局（`root_dir` 默认为 [`AppConfig::recordings_dir`]）：
//! - `root_dir/index.toml`：索引文件（`next_id` + `entries`）；
//! - `root_dir/trash/`：回收站目录，移入回收站的文件实际存放于此。
//!
//! 录屏文件本体仍保存在用户设置的「默认保存目录」中；本模块只维护索引与回收站，
//! 不会移动/删除未通过本模块管理的文件。

use crate::core::config::AppConfig;
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

const INDEX_FILE_NAME: &str = "index.toml";
const TRASH_DIR_NAME: &str = "trash";

/// 索引中的一条录屏记录。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordingEntry {
    /// 稳定自增 ID（记录被删除后不复用）。
    pub id: u64,
    /// 创建/修改时间（Unix 秒）。
    pub created_at: i64,
    /// 本地时间展示文案，格式 `%Y-%m-%d %H:%M:%S`。
    pub display_time: String,
    /// 录屏文件当前所在路径；移入回收站后指向 `root_dir/trash/` 下的文件。
    pub file_path: PathBuf,
    /// 小写扩展名（`mp4` / `gif`）。
    pub format: String,
    /// 文件大小（字节）。
    pub size_bytes: u64,
    /// 帧数；扫描得到的未知值记为 0。
    pub frames: u64,
    /// 时长（秒）；扫描得到的未知值记为 0.0。
    pub duration_secs: f32,
    /// 是否位于回收站。
    pub trashed: bool,
    /// 移入回收站前的原始路径；仅回收站条目有值。
    pub trashed_from: Option<PathBuf>,
}

/// 索引文件 `index.toml` 的内存形态。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct RecordingIndexFile {
    next_id: u64,
    entries: Vec<RecordingEntry>,
}

/// 录屏文件索引与回收站存储。
pub struct RecordingStore {
    root_dir: PathBuf,
    next_id: u64,
    entries: Vec<RecordingEntry>,
}

impl RecordingStore {
    /// 使用默认数据目录（[`AppConfig::recordings_dir`]）加载索引。
    pub fn load_default() -> Self {
        Self::load_from_dir(AppConfig::recordings_dir())
    }

    /// 从指定目录加载索引。索引文件不存在或已损坏时回退为空索引，不创建任何文件。
    pub fn load_from_dir(root_dir: PathBuf) -> Self {
        let index_path = root_dir.join(INDEX_FILE_NAME);
        let parsed = match fs::read_to_string(&index_path) {
            Ok(text) => match toml::from_str::<RecordingIndexFile>(&text) {
                Ok(data) => data,
                Err(e) => {
                    tracing::warn!(
                        "录屏索引文件损坏，已回退为空索引 ({}): {e}",
                        index_path.display()
                    );
                    RecordingIndexFile::default()
                }
            },
            Err(e) if e.kind() == ErrorKind::NotFound => RecordingIndexFile::default(),
            Err(e) => {
                tracing::warn!(
                    "读取录屏索引文件失败，已回退为空索引 ({}): {e}",
                    index_path.display()
                );
                RecordingIndexFile::default()
            }
        };

        // 即使索引里记录的 next_id 偏小（例如手工编辑/损坏恢复），也不能让新 ID 与已有记录冲突。
        let max_entry_id = parsed.entries.iter().map(|e| e.id).max().unwrap_or(0);
        let next_id = parsed.next_id.max(max_entry_id.saturating_add(1)).max(1);

        let mut store = Self {
            root_dir,
            next_id,
            entries: parsed.entries,
        };
        store.sort_entries();
        store
    }

    /// 索引根目录（索引文件位于 `root_dir/index.toml`，回收站位于 `root_dir/trash/`）。
    #[allow(dead_code)]
    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    /// 写入索引文件；目录不存在时自动创建。
    pub fn save_index(&self) -> Result<(), String> {
        fs::create_dir_all(&self.root_dir)
            .map_err(|e| format!("创建录屏索引目录失败 ({}): {e}", self.root_dir.display()))?;
        let data = RecordingIndexFile {
            next_id: self.next_id.max(1),
            entries: self.entries.clone(),
        };
        let text = toml::to_string_pretty(&data).map_err(|e| format!("序列化录屏索引失败: {e}"))?;
        let index_path = self.root_dir.join(INDEX_FILE_NAME);
        fs::write(&index_path, text)
            .map_err(|e| format!("写入录屏索引失败 ({}): {e}", index_path.display()))?;
        Ok(())
    }

    /// 活动（未移入回收站）的录屏记录，按时间倒序（最新在前）。
    pub fn active_entries(&self) -> impl Iterator<Item = &RecordingEntry> {
        self.entries.iter().filter(|e| !e.trashed)
    }

    /// 回收站中的录屏记录，按时间倒序（最新在前）。
    pub fn trashed_entries(&self) -> impl Iterator<Item = &RecordingEntry> {
        self.entries.iter().filter(|e| e.trashed)
    }

    /// 扫描 `dir` 下一层（不递归）的 `.mp4` / `.gif` 文件，把尚未索引的文件加入索引。
    ///
    /// - 按规范化绝对路径去重，已索引的文件不会重复加入，也不会覆盖其已有的帧数/时长；
    /// - `created_at` / `display_time` 取文件修改时间，`format` 为小写扩展名，
    ///   `frames = 0`、`duration_secs = 0.0`；
    /// - 目录不存在/不可读时返回 0，不报错、不 panic；
    /// - 有新增时保存索引；返回新增条目数量。
    pub fn scan_dir(&mut self, dir: &Path) -> usize {
        let read_dir = match fs::read_dir(dir) {
            Ok(iter) => iter,
            Err(e) => {
                if e.kind() != ErrorKind::NotFound {
                    tracing::warn!("扫描录屏目录失败 ({}): {e}", dir.display());
                }
                return 0;
            }
        };

        let mut known: HashSet<String> = self
            .entries
            .iter()
            .map(|e| path_key(&e.file_path))
            .collect();
        let mut added = 0usize;

        for dirent in read_dir {
            let dirent = match dirent {
                Ok(d) => d,
                Err(e) => {
                    tracing::warn!("读取录屏目录项失败 ({}): {e}", dir.display());
                    continue;
                }
            };
            let path = dirent.path();
            // 只收普通文件：跟随符号链接判断类型，跳过子目录（不递归）。
            let meta = match fs::metadata(&path) {
                Ok(m) => m,
                Err(_) => continue,
            };
            if !meta.is_file() {
                continue;
            }
            let format = extension_lower(&path);
            if !is_recording_extension(&format) {
                continue;
            }
            let normalized = normalize_path(&path);
            let key = path_key(&normalized);
            if !known.insert(key) {
                continue;
            }
            let (created_at, display_time) = modified_time(&meta);
            let id = self.allocate_id();
            self.entries.push(RecordingEntry {
                id,
                created_at,
                display_time,
                file_path: normalized,
                format,
                size_bytes: meta.len(),
                frames: 0,
                duration_secs: 0.0,
                trashed: false,
                trashed_from: None,
            });
            added += 1;
        }

        if added > 0 {
            self.sort_entries();
            if let Err(e) = self.save_index() {
                tracing::warn!("扫描录屏目录后保存索引失败: {e}");
            }
        }
        added
    }

    /// 录制完成时登记录屏文件。
    ///
    /// - 文件必须存在且为普通文件，否则返回中文 Err；
    /// - 若该路径已被索引，则更新 `frames` / `duration_secs` / `size_bytes`，保留
    ///   `id` / `created_at` / `display_time`；
    /// - 否则新建条目（`created_at` / `display_time` 取文件修改时间）；
    /// - 成功后保存索引并返回条目 ID。
    pub fn record_file(
        &mut self,
        path: &Path,
        frames: u64,
        duration_secs: f32,
    ) -> Result<u64, String> {
        let meta = fs::metadata(path).map_err(|e| {
            if e.kind() == ErrorKind::NotFound {
                format!("录屏文件不存在: {}", path.display())
            } else {
                format!("读取录屏文件信息失败 ({}): {e}", path.display())
            }
        })?;
        if !meta.is_file() {
            return Err(format!("录屏路径不是文件: {}", path.display()));
        }
        let duration_secs = sanitize_duration(duration_secs);
        let size_bytes = meta.len();
        let normalized = normalize_path(path);
        let key = path_key(&normalized);

        // 优先匹配活动条目；没有时再匹配同路径的回收站条目（正常流程不会出现）。
        let existing = self
            .entries
            .iter()
            .position(|e| !e.trashed && path_key(&e.file_path) == key)
            .or_else(|| {
                self.entries
                    .iter()
                    .position(|e| path_key(&e.file_path) == key)
            });

        if let Some(idx) = existing {
            let id = self.entries[idx].id;
            {
                let entry = &mut self.entries[idx];
                entry.frames = frames;
                entry.duration_secs = duration_secs;
                entry.size_bytes = size_bytes;
            }
            // 清理同一物理路径上多余的 active 重复记录（保留本次更新的条目与回收站条目）。
            self.entries
                .retain(|e| e.id == id || e.trashed || path_key(&e.file_path) != key);
            self.save_index()?;
            return Ok(id);
        }

        let id = self.allocate_id();
        let (created_at, display_time) = modified_time(&meta);
        let format = extension_lower(&normalized);
        self.entries.push(RecordingEntry {
            id,
            created_at,
            display_time,
            file_path: normalized,
            format,
            size_bytes,
            frames,
            duration_secs,
            trashed: false,
            trashed_from: None,
        });
        self.sort_entries();
        self.save_index()?;
        Ok(id)
    }

    /// 把指定记录的文件移动到 `root_dir/trash/`。
    ///
    /// - 文件缺失、ID 不存在或已在回收站中时返回中文 Err；
    /// - 目标重名时自动追加 ` (1)`、` (2)` … 后缀；
    /// - 跨盘移动（rename 失败）时退化为 copy + remove；
    /// - 成功后更新 `trashed` / `file_path` / `trashed_from` 并保存索引。
    pub fn move_to_trash(&mut self, id: u64) -> Result<(), String> {
        let idx = self
            .entry_index(id)
            .ok_or_else(|| format!("未找到录屏记录 (id={id})"))?;
        if self.entries[idx].trashed {
            return Err("该录屏已在回收站中，无需重复移入".to_string());
        }

        let src = self.entries[idx].file_path.clone();
        let meta = fs::metadata(&src).map_err(|e| {
            if e.kind() == ErrorKind::NotFound {
                format!("录屏文件不存在，可能已被移动或删除: {}", src.display())
            } else {
                format!("读取录屏文件信息失败 ({}): {e}", src.display())
            }
        })?;
        if !meta.is_file() {
            return Err(format!(
                "录屏路径不是文件，无法移入回收站: {}",
                src.display()
            ));
        }

        let trash_dir = self.root_dir.join(TRASH_DIR_NAME);
        fs::create_dir_all(&trash_dir)
            .map_err(|e| format!("创建回收站目录失败 ({}): {e}", trash_dir.display()))?;

        let fallback_name = {
            let entry = &self.entries[idx];
            let ext = if entry.format.is_empty() {
                "mp4"
            } else {
                entry.format.as_str()
            };
            OsString::from(format!("recording_{}.{ext}", entry.id))
        };
        let file_name = self.entries[idx]
            .file_path
            .file_name()
            .map(|n| n.to_os_string())
            .unwrap_or(fallback_name);
        let dst = unique_destination(&trash_dir, &file_name, &src);

        move_file(&src, &dst).map_err(|e| format!("移动文件到回收站失败: {e}"))?;

        {
            let entry = &mut self.entries[idx];
            entry.trashed_from = Some(src);
            entry.file_path = dst;
            entry.trashed = true;
        }
        self.save_index()
            .map_err(|e| format!("文件已移入回收站，但保存索引失败: {e}"))?;
        Ok(())
    }

    /// 把回收站中的文件移回 `trashed_from` 记录的原位置（父目录不存在时自动创建）。
    ///
    /// - ID 不存在、记录不在回收站、回收站文件缺失或原位置已存在同名文件时返回中文 Err，
    ///   且不会改动索引/文件；
    /// - 还原成功后清空 `trashed_from`、更新 `file_path` 与 `trashed` 并保存索引。
    pub fn restore_from_trash(&mut self, id: u64) -> Result<(), String> {
        let idx = self
            .entry_index(id)
            .ok_or_else(|| format!("未找到录屏记录 (id={id})"))?;
        let src = {
            let entry = &self.entries[idx];
            if !entry.trashed {
                return Err("该录屏不在回收站中，无需还原".to_string());
            }
            entry.file_path.clone()
        };
        let dst = self.entries[idx]
            .trashed_from
            .clone()
            .ok_or_else(|| "回收站记录缺少原始位置，无法还原".to_string())?;

        let meta = fs::metadata(&src).map_err(|e| {
            if e.kind() == ErrorKind::NotFound {
                format!("回收站中的文件不存在，无法还原: {}", src.display())
            } else {
                format!("读取回收站文件信息失败 ({}): {e}", src.display())
            }
        })?;
        if !meta.is_file() {
            return Err(format!(
                "回收站中的路径不是文件，无法还原: {}",
                src.display()
            ));
        }

        if let Some(parent) = dst.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .map_err(|e| format!("创建还原目录失败 ({}): {e}", parent.display()))?;
        }
        if fs::symlink_metadata(&dst).is_ok() {
            return Err(format!("还原失败：原位置已存在同名文件: {}", dst.display()));
        }

        // 在目标尚不存在时计算路径键，便于与索引中已失效的旧路径记录对齐。
        let dst_key = path_key(&dst);
        move_file(&src, &dst).map_err(|e| format!("从回收站还原文件失败: {e}"))?;

        {
            let entry = &mut self.entries[idx];
            entry.file_path = dst;
            entry.trashed = false;
            entry.trashed_from = None;
        }
        // 若同一路径上还有其它已失效的 active 记录（其文件此前已被移走/删除），
        // 还原后只保留当前条目，避免同一文件被重复索引。
        self.entries
            .retain(|e| e.id == id || e.trashed || path_key(&e.file_path) != dst_key);

        self.save_index()
            .map_err(|e| format!("文件已还原，但保存索引失败: {e}"))?;
        Ok(())
    }

    /// 彻底删除指定记录的文件（文件已不存在时忽略）并从索引移除，保存索引。
    pub fn delete_permanently(&mut self, id: u64) -> Result<(), String> {
        let idx = self
            .entry_index(id)
            .ok_or_else(|| format!("未找到录屏记录 (id={id})"))?;
        let path = self.entries[idx].file_path.clone();
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(format!("删除文件失败 ({}): {e}", path.display())),
        }
        self.entries.remove(idx);
        self.save_index()
            .map_err(|e| format!("文件已删除，但保存索引失败: {e}"))?;
        Ok(())
    }

    /// 只移除索引记录，不删除磁盘文件（用于缺失文件清理）。
    pub fn remove_entry(&mut self, id: u64) {
        if let Some(idx) = self.entry_index(id) {
            self.entries.remove(idx);
            if let Err(e) = self.save_index() {
                tracing::warn!("移除录屏索引记录后保存失败 (id={id}): {e}");
            }
        }
    }

    /// 清空回收站：删除所有 trashed 条目的文件与记录，保留 active 条目。
    ///
    /// 文件已不存在时忽略；若个别文件删除失败（如被占用），保留对应记录并返回中文 Err，
    /// 以便用户重试，其余可删除的条目仍会被清理。
    pub fn empty_trash(&mut self) -> Result<(), String> {
        let mut kept: Vec<RecordingEntry> = Vec::with_capacity(self.entries.len());
        let mut failures: Vec<String> = Vec::new();

        for entry in self.entries.drain(..) {
            if !entry.trashed {
                kept.push(entry);
                continue;
            }
            match fs::remove_file(&entry.file_path) {
                Ok(()) => {}
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => {
                    failures.push(format!("{}: {e}", entry.file_path.display()));
                    kept.push(entry);
                }
            }
        }
        self.entries = kept;

        let save_result = self.save_index();
        if let Err(e) = save_result {
            if failures.is_empty() {
                return Err(e);
            }
            return Err(format!(
                "清空回收站未完成：{} 个文件无法删除（{}）；且保存索引失败: {e}",
                failures.len(),
                failures.join("；")
            ));
        }
        if !failures.is_empty() {
            return Err(format!(
                "清空回收站未完成：{} 个文件无法删除（{}）",
                failures.len(),
                failures.join("；")
            ));
        }
        Ok(())
    }

    fn entry_index(&self, id: u64) -> Option<usize> {
        self.entries.iter().position(|e| e.id == id)
    }

    fn allocate_id(&mut self) -> u64 {
        let id = self.next_id.max(1);
        self.next_id = id.saturating_add(1);
        id
    }

    /// 保持条目按时间倒序（最新在前）；时间相同时按 ID 倒序，保证顺序稳定。
    fn sort_entries(&mut self) {
        self.entries.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| b.id.cmp(&a.id))
        });
    }
}

fn sanitize_duration(duration_secs: f32) -> f32 {
    if duration_secs > 0.0 && duration_secs.is_finite() {
        duration_secs
    } else {
        0.0
    }
}

fn extension_lower(path: &Path) -> String {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .unwrap_or_default()
}

fn is_recording_extension(ext: &str) -> bool {
    matches!(ext, "mp4" | "gif")
}

/// 取文件修改时间（Unix 秒）及对应的本地时间展示文案；读取失败时回退到当前时间。
fn modified_time(meta: &fs::Metadata) -> (i64, String) {
    let dt = meta
        .modified()
        .map(DateTime::<Local>::from)
        .unwrap_or_else(|_| Local::now());
    (dt.timestamp(), dt.format("%Y-%m-%d %H:%M:%S").to_string())
}

/// 规范化绝对路径：优先 `canonicalize`（解析符号链接、`..`、大小写），
/// 不存在时退化为绝对路径的纯词法清理。Windows 下对短路径去掉 `\\?\` 前缀，便于展示与外部打开。
fn normalize_path(path: &Path) -> PathBuf {
    if let Ok(canonical) = fs::canonicalize(path) {
        return strip_verbatim_prefix(canonical);
    }
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    clean_path_lexically(&absolute)
}

/// 去重/比较用的路径键：规范化为绝对路径；Windows 下统一分隔符并忽略大小写。
fn path_key(path: &Path) -> String {
    let normalized = normalize_path(path);
    let text = normalized.to_string_lossy();
    #[cfg(windows)]
    {
        text.replace('/', "\\").to_lowercase()
    }
    #[cfg(not(windows))]
    {
        text.into_owned()
    }
}

/// 纯词法清理：去掉 `.`、折叠 `..`，保留根/盘符前缀。
fn clean_path_lexically(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir) | Some(Component::Prefix(_)) | None => {
                    if out.as_os_str().is_empty() {
                        out.push(comp.as_os_str());
                    }
                }
                Some(Component::ParentDir) | Some(Component::CurDir) => {
                    out.push(comp.as_os_str());
                }
            },
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Windows 下 `canonicalize` 会返回 `\\?\C:\...` 形式的 verbatim 路径；
/// 对短于 `MAX_PATH` 的路径去掉该前缀，方便 UI 展示、Explorer 打开与外部工具使用。
#[cfg(windows)]
fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    const VERBATIM_PREFIX: [u16; 4] = [b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16];
    const UNC_PREFIX: [u16; 4] = [b'U' as u16, b'N' as u16, b'C' as u16, b'\\' as u16];

    let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    if wide.len() <= VERBATIM_PREFIX.len() || wide[..VERBATIM_PREFIX.len()] != VERBATIM_PREFIX {
        return path;
    }
    let rest = &wide[VERBATIM_PREFIX.len()..];
    let stripped: Vec<u16> = if rest.len() > UNC_PREFIX.len()
        && rest[..UNC_PREFIX.len()]
            .iter()
            .zip(UNC_PREFIX.iter())
            .all(|(a, b)| (*a as u8).eq_ignore_ascii_case(&(*b as u8)))
    {
        // \\?\UNC\server\share -> \\server\share
        let mut out = vec![b'\\' as u16, b'\\' as u16];
        out.extend_from_slice(&rest[UNC_PREFIX.len()..]);
        out
    } else if rest.len() >= 3
        && rest[1] == b':' as u16
        && (rest[2] == b'\\' as u16 || rest[2] == b'/' as u16)
    {
        // \\?\C:\... -> C:\...
        rest.to_vec()
    } else {
        return path;
    };
    // 超长路径（>= MAX_PATH）保留 verbatim 前缀，以维持长路径支持。
    if stripped.len() < 260 {
        PathBuf::from(OsString::from_wide(&stripped))
    } else {
        path
    }
}

#[cfg(not(windows))]
fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    path
}

fn destination_conflicts(candidate: &Path, src_key: &str) -> bool {
    fs::symlink_metadata(candidate).is_ok() || path_key(candidate) == src_key
}

/// 在 `dir` 下为 `src` 选择一个不冲突的目标文件名；重名时追加 ` (1)`、` (2)` … 后缀。
fn unique_destination(dir: &Path, file_name: &OsStr, src: &Path) -> PathBuf {
    let src_key = path_key(src);
    let first = dir.join(file_name);
    if !destination_conflicts(&first, &src_key) {
        return first;
    }
    let name = file_name.to_string_lossy().into_owned();
    let (stem, ext) = match name.rfind('.') {
        Some(pos) if pos > 0 => (&name[..pos], &name[pos..]),
        _ => (name.as_str(), ""),
    };
    for n in 1..=9_999u32 {
        let candidate = dir.join(format!("{stem} ({n}){ext}"));
        if !destination_conflicts(&candidate, &src_key) {
            return candidate;
        }
    }
    // 极端情况（近万个同名文件）退化为带 PID/时间戳的名字，避免死循环。
    dir.join(format!(
        "{stem}_{}_{}{ext}",
        std::process::id(),
        Local::now().timestamp()
    ))
}

fn is_cross_device_error(err: &std::io::Error) -> bool {
    if err.kind() == ErrorKind::CrossesDevices {
        return true;
    }
    #[cfg(windows)]
    if err.raw_os_error() == Some(17) {
        // ERROR_NOT_SAME_DEVICE
        return true;
    }
    #[cfg(unix)]
    if err.raw_os_error() == Some(18) {
        // EXDEV
        return true;
    }
    false
}

/// 移动文件：优先 `rename`；跨盘（或文件系统不支持 rename）时退化为 copy + remove。
fn move_file(src: &Path, dst: &Path) -> Result<(), String> {
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(rename_err) => {
            if !is_cross_device_error(&rename_err) {
                return Err(format!("重命名文件失败: {rename_err}"));
            }
            if let Err(copy_err) = fs::copy(src, dst) {
                // 复制可能已创建部分目标文件，清理掉，避免回收站/原目录留下残缺文件。
                let _ = fs::remove_file(dst);
                return Err(format!("跨盘复制文件失败: {copy_err}"));
            }
            if let Err(remove_err) = fs::remove_file(src) {
                let _ = fs::remove_file(dst);
                return Err(format!("跨盘移动时无法删除原文件: {remove_err}"));
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

    /// 测试用临时目录：`temp_dir()` 下的唯一目录，Drop 时递归清理。
    struct TempRoot {
        dir: PathBuf,
    }

    impl TempRoot {
        fn new(tag: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "flashcap_recordings_test_{tag}_{}_{nanos}_{seq}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("创建测试临时目录失败");
            Self { dir }
        }

        fn store_root(&self) -> PathBuf {
            self.dir.join("store")
        }

        fn save_dir(&self) -> PathBuf {
            self.dir.join("captures")
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn write_file(path: &Path, bytes: &[u8]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("创建测试子目录失败");
        }
        fs::write(path, bytes).expect("写入测试文件失败");
    }

    fn entry_by_id<'a>(store: &'a RecordingStore, id: u64) -> &'a RecordingEntry {
        store
            .active_entries()
            .chain(store.trashed_entries())
            .find(|e| e.id == id)
            .unwrap_or_else(|| panic!("索引中应存在 id={id} 的记录"))
    }

    fn is_indexed(store: &RecordingStore, path: &Path) -> bool {
        let key = path_key(path);
        store
            .active_entries()
            .chain(store.trashed_entries())
            .any(|e| path_key(&e.file_path) == key)
    }

    #[test]
    fn record_file_creates_updates_and_persists() {
        let temp = TempRoot::new("record");
        let root = temp.store_root();
        let save_dir = temp.save_dir();
        let mut store = RecordingStore::load_from_dir(root.clone());
        assert_eq!(store.root_dir(), root.as_path());
        assert_eq!(store.active_entries().count(), 0);
        assert_eq!(store.trashed_entries().count(), 0);

        // 新增
        let file = save_dir.join("rec_001.mp4");
        write_file(&file, b"first");
        let expected_path = normalize_path(&file);
        let (expected_created, expected_display) =
            modified_time(&fs::metadata(&file).expect("读取测试文件元数据失败"));
        let id = store
            .record_file(&file, 30, 1.5)
            .expect("record_file 新增失败");
        assert_eq!(id, 1, "首个条目 ID 应为 1");
        let entry = entry_by_id(&store, id).clone();
        assert_eq!(entry.id, id);
        assert_eq!(entry.file_path, expected_path);
        assert_eq!(entry.format, "mp4");
        assert_eq!(entry.size_bytes, 5);
        assert_eq!(entry.frames, 30);
        assert!((entry.duration_secs - 1.5).abs() < 1e-6);
        assert!(!entry.trashed);
        assert!(entry.trashed_from.is_none());
        assert_eq!(entry.created_at, expected_created);
        assert_eq!(entry.display_time, expected_display);
        assert_eq!(entry.display_time.len(), 19);
        assert_eq!(store.active_entries().count(), 1);

        // 更新：保留 id / created_at / display_time，刷新 frames / duration / size
        write_file(&file, b"second-content");
        let id2 = store
            .record_file(&file, 60, 2.5)
            .expect("record_file 更新失败");
        assert_eq!(id2, id);
        assert_eq!(store.active_entries().count(), 1);
        let updated = entry_by_id(&store, id).clone();
        assert_eq!(updated.frames, 60);
        assert!((updated.duration_secs - 2.5).abs() < 1e-6);
        assert_eq!(updated.size_bytes, b"second-content".len() as u64);
        assert_eq!(updated.created_at, entry.created_at);
        assert_eq!(updated.display_time, entry.display_time);
        assert_eq!(updated.file_path, expected_path);

        // 重新加载：数据已持久化
        let mut reloaded = RecordingStore::load_from_dir(root.clone());
        assert_eq!(reloaded.active_entries().count(), 1);
        let persisted = entry_by_id(&reloaded, id).clone();
        assert_eq!(persisted.frames, 60);
        assert_eq!(persisted.size_bytes, b"second-content".len() as u64);
        assert!((persisted.duration_secs - 2.5).abs() < 1e-6);
        assert_eq!(persisted.created_at, entry.created_at);
        assert_eq!(persisted.display_time, entry.display_time);

        // 重载后新录制的 ID 继续递增，且新条目排在活动列表最前（最新在前）
        let second = save_dir.join("rec_002.gif");
        write_file(&second, b"gif-bytes");
        let id3 = reloaded
            .record_file(&second, 12, 0.8)
            .expect("record_file 第二个文件失败");
        assert_eq!(id3, id + 1);
        assert_eq!(reloaded.active_entries().count(), 2);
        assert_eq!(
            reloaded.active_entries().next().map(|e| e.id),
            Some(id3),
            "active_entries 应按时间倒序，新录制的排在最前"
        );
        assert_eq!(
            entry_by_id(&reloaded, id3).format,
            "gif",
            "format 应为小写扩展名"
        );

        // 非有限/负数时长归零，避免写入 NaN 影响索引
        let weird = save_dir.join("weird.mp4");
        write_file(&weird, b"weird");
        let weird_id = reloaded
            .record_file(&weird, 2, f32::NAN)
            .expect("NaN 时长应被归一化而不是报错");
        assert_eq!(entry_by_id(&reloaded, weird_id).duration_secs, 0.0);
        let weird_id2 = reloaded
            .record_file(&weird, 2, -5.0)
            .expect("负时长应被归一化而不是报错");
        assert_eq!(weird_id2, weird_id);
        assert_eq!(entry_by_id(&reloaded, weird_id).duration_secs, 0.0);

        // 缺失文件 / 非文件路径返回可读中文错误
        let missing = save_dir.join("missing.mp4");
        let err = reloaded
            .record_file(&missing, 1, 0.1)
            .expect_err("不存在的文件应报错");
        assert!(err.contains("不存在"), "unexpected err: {err}");
        let dir_path = save_dir.join("not_a_file.mp4");
        fs::create_dir_all(&dir_path).expect("创建目录失败");
        let err = reloaded
            .record_file(&dir_path, 1, 0.1)
            .expect_err("目录不能作为录屏文件");
        assert!(err.contains("不是文件"), "unexpected err: {err}");

        // 最终重新加载校验
        let final_store = RecordingStore::load_from_dir(root.clone());
        assert_eq!(final_store.active_entries().count(), 3);
        assert_eq!(entry_by_id(&final_store, weird_id).frames, 2);
        assert!(
            entry_by_id(&final_store, weird_id).duration_secs == 0.0,
            "归一化后的时长应被持久化"
        );
    }

    #[test]
    fn scan_dir_dedups_and_only_collects_mp4_gif() {
        let temp = TempRoot::new("scan");
        let root = temp.store_root();
        let save_dir = temp.save_dir();
        let mut store = RecordingStore::load_from_dir(root.clone());

        // 先由 record_file 索引一个文件，扫描不应重复加入或覆盖其帧数/时长
        let already = save_dir.join("already.mp4");
        write_file(&already, b"indexed");
        let already_id = store.record_file(&already, 12, 0.8).expect("预置录屏失败");
        let already_before = entry_by_id(&store, already_id).clone();

        let mp4 = save_dir.join("clip.mp4");
        let gif = save_dir.join("anim.GIF");
        write_file(&mp4, b"mp4-bytes");
        write_file(&gif, b"gif");
        write_file(&save_dir.join("note.txt"), b"text");
        write_file(&save_dir.join("shot.png"), b"png");
        write_file(&save_dir.join("noext"), b"x");
        write_file(&save_dir.join("nested").join("deep.mp4"), b"deep");
        fs::create_dir_all(save_dir.join("folder.mp4")).expect("创建同名目录失败");

        let added = store.scan_dir(&save_dir);
        assert_eq!(added, 2, "只应新增 clip.mp4 与 anim.GIF");
        assert_eq!(store.active_entries().count(), 3);
        assert_eq!(store.trashed_entries().count(), 0);

        // 已索引文件不被重复加入，元数据不被扫描覆盖
        let already_after = entry_by_id(&store, already_id).clone();
        assert_eq!(already_after.frames, 12);
        assert_eq!(already_after.duration_secs, 0.8);
        assert_eq!(already_after.size_bytes, 7);
        assert_eq!(already_after.created_at, already_before.created_at);
        assert_eq!(already_after.display_time, already_before.display_time);
        assert_eq!(already_after.file_path, already_before.file_path);

        // 扫描加入的条目：字段按约定填充，时间取文件修改时间
        let (expected_ts, expected_display) =
            modified_time(&fs::metadata(&mp4).expect("读取测试文件元数据失败"));
        let clip = store
            .active_entries()
            .find(|e| e.file_path == normalize_path(&mp4))
            .expect("clip.mp4 应被索引")
            .clone();
        assert_eq!(clip.format, "mp4");
        assert_eq!(clip.size_bytes, b"mp4-bytes".len() as u64);
        assert_eq!(clip.frames, 0);
        assert_eq!(clip.duration_secs, 0.0);
        assert!(!clip.trashed);
        assert!(clip.trashed_from.is_none());
        assert_eq!(clip.created_at, expected_ts);
        assert_eq!(clip.display_time, expected_display);

        let anim = store
            .active_entries()
            .find(|e| e.file_path == normalize_path(&gif))
            .expect("anim.GIF 应被索引")
            .clone();
        assert_eq!(anim.format, "gif", "扩展名应规范化为小写");
        assert_eq!(anim.size_bytes, 3);
        assert_eq!(anim.frames, 0);
        assert_eq!(anim.duration_secs, 0.0);

        // 非 mp4/gif、无扩展名、子目录、同名目录都不应进入索引
        assert!(!is_indexed(&store, &save_dir.join("note.txt")));
        assert!(!is_indexed(&store, &save_dir.join("shot.png")));
        assert!(!is_indexed(&store, &save_dir.join("noext")));
        assert!(!is_indexed(
            &store,
            &save_dir.join("nested").join("deep.mp4")
        ));
        assert!(!is_indexed(&store, &save_dir.join("folder.mp4")));
        assert!(
            store
                .active_entries()
                .all(|e| matches!(e.format.as_str(), "mp4" | "gif")),
            "索引中只应出现 mp4/gif"
        );

        // 重复扫描（含 `.`、`..` 等不同写法）按规范化绝对路径去重
        assert_eq!(store.scan_dir(&save_dir), 0);
        assert_eq!(store.scan_dir(&save_dir.join(".")), 0);
        assert_eq!(store.scan_dir(&save_dir.join("nested").join("..")), 0);
        assert_eq!(store.active_entries().count(), 3);

        // 扫描子目录：仅一层，新增 deep.mp4
        assert_eq!(store.scan_dir(&save_dir.join("nested")), 1);
        assert_eq!(store.active_entries().count(), 4);
        assert!(is_indexed(
            &store,
            &save_dir.join("nested").join("deep.mp4")
        ));
        assert_eq!(store.scan_dir(&save_dir.join("nested")), 0);

        // 不存在/不是目录的路径：返回 0，不 panic、不报错
        assert_eq!(store.scan_dir(&save_dir.join("does_not_exist")), 0);
        assert_eq!(store.scan_dir(&save_dir.join("note.txt")), 0);
        assert_eq!(store.active_entries().count(), 4);

        // 扫描结果已持久化
        let reloaded = RecordingStore::load_from_dir(root.clone());
        assert_eq!(reloaded.active_entries().count(), 4);
        assert!(reloaded.active_entries().any(|e| e.id == already_id));
    }

    #[test]
    fn move_to_trash_restore_and_reload() {
        let temp = TempRoot::new("trash");
        let root = temp.store_root();
        let save_dir = temp.save_dir();
        let mut store = RecordingStore::load_from_dir(root.clone());

        let dir_a = save_dir.join("a");
        let dir_b = save_dir.join("b");
        let file_a = dir_a.join("rec.mp4");
        let file_b = dir_b.join("rec.mp4");
        write_file(&file_a, b"from-a");
        write_file(&file_b, b"from-b");
        let id_a = store.record_file(&file_a, 10, 0.5).expect("登记 a 失败");
        let id_b = store.record_file(&file_b, 20, 1.0).expect("登记 b 失败");
        let orig_a = normalize_path(&file_a);
        let orig_b = normalize_path(&file_b);
        let trash_dir = root.join("trash");

        // 移入回收站（跨目录移动）
        store.move_to_trash(id_a).expect("a 移入回收站失败");
        assert!(!file_a.exists(), "原位置文件应已移走");
        let trashed_a = store
            .trashed_entries()
            .find(|e| e.id == id_a)
            .expect("a 应在回收站")
            .clone();
        assert!(trashed_a.trashed);
        assert_eq!(trashed_a.trashed_from.as_deref(), Some(orig_a.as_path()));
        assert_eq!(trashed_a.file_path.parent(), Some(trash_dir.as_path()));
        assert_eq!(
            trashed_a.file_path.file_name(),
            Some(OsStr::new("rec.mp4")),
            "回收站内应保留原文件名"
        );
        assert_eq!(
            fs::read(&trashed_a.file_path).expect("读取回收站文件失败"),
            b"from-a"
        );
        assert_eq!(store.active_entries().count(), 1);
        assert_eq!(store.trashed_entries().count(), 1);

        // 重复移入应返回清晰错误，状态不变
        let repeated = store.move_to_trash(id_a).expect_err("重复移入应报错");
        assert!(repeated.contains("回收站"), "unexpected err: {repeated}");
        assert_eq!(store.trashed_entries().count(), 1);

        // 目标重名时加后缀：b/rec.mp4 与 a/rec.mp4 同名
        store.move_to_trash(id_b).expect("b 移入回收站失败");
        assert!(!file_b.exists());
        let trashed_b = store
            .trashed_entries()
            .find(|e| e.id == id_b)
            .expect("b 应在回收站")
            .clone();
        assert_ne!(
            trashed_b.file_path, trashed_a.file_path,
            "重名目标应自动加后缀"
        );
        assert_eq!(
            trashed_b
                .file_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned()),
            Some("rec (1).mp4".to_string())
        );
        assert!(trashed_a.file_path.exists(), "先移入的文件不应被覆盖");
        assert!(trashed_b.file_path.exists());
        assert_eq!(fs::read(&trashed_b.file_path).unwrap(), b"from-b");
        assert_eq!(
            fs::read_dir(&trash_dir)
                .expect("读取回收站目录失败")
                .count(),
            2
        );
        assert_eq!(store.active_entries().count(), 0);
        assert_eq!(store.trashed_entries().count(), 2);

        // 重载：回收站状态与 trashed_from 持久化
        let mut reloaded = RecordingStore::load_from_dir(root.clone());
        assert_eq!(reloaded.active_entries().count(), 0);
        assert_eq!(reloaded.trashed_entries().count(), 2);
        let reloaded_a = reloaded
            .trashed_entries()
            .find(|e| e.id == id_a)
            .expect("a 的回收站状态应持久化")
            .clone();
        assert_eq!(reloaded_a.file_path, trashed_a.file_path);
        assert_eq!(reloaded_a.trashed_from.as_deref(), Some(orig_a.as_path()));

        // 还原 a：文件回到原位置，状态恢复为 active
        reloaded.restore_from_trash(id_a).expect("还原 a 失败");
        assert!(file_a.exists());
        assert_eq!(fs::read(&file_a).unwrap(), b"from-a");
        assert!(!trashed_a.file_path.exists(), "回收站中的副本应已移走");
        let restored_a = reloaded
            .active_entries()
            .find(|e| e.id == id_a)
            .expect("a 应恢复为 active")
            .clone();
        assert!(!restored_a.trashed);
        assert!(restored_a.trashed_from.is_none());
        assert_eq!(restored_a.file_path, orig_a);
        assert_eq!(reloaded.trashed_entries().count(), 1);

        // 对不在回收站的记录再次还原应报错
        let err = reloaded
            .restore_from_trash(id_a)
            .expect_err("活动记录不能还原");
        assert!(err.contains("回收站"), "unexpected err: {err}");

        // 原位置已存在同名文件时，还原返回清晰错误且不改动现有文件/回收站文件
        write_file(&file_b, b"blocker");
        let err = reloaded
            .restore_from_trash(id_b)
            .expect_err("目标已存在时应报错");
        assert!(err.contains("已存在"), "unexpected err: {err}");
        let still_b = reloaded
            .trashed_entries()
            .find(|e| e.id == id_b)
            .expect("b 应仍在回收站")
            .clone();
        assert!(still_b.trashed);
        assert!(still_b.file_path.exists());
        assert_eq!(fs::read(&file_b).unwrap(), b"blocker");

        // 清除冲突并删除原父目录后，还原应自动重建父目录
        fs::remove_file(&file_b).expect("移除占位文件失败");
        fs::remove_dir_all(&dir_b).expect("删除原父目录失败");
        reloaded.restore_from_trash(id_b).expect("还原 b 失败");
        assert!(file_b.exists(), "还原时应重建父目录");
        assert_eq!(fs::read(&file_b).unwrap(), b"from-b");
        assert_eq!(reloaded.active_entries().count(), 2);
        assert_eq!(reloaded.trashed_entries().count(), 0);
        let restored_b = entry_by_id(&reloaded, id_b).clone();
        assert!(!restored_b.trashed);
        assert!(restored_b.trashed_from.is_none());
        assert_eq!(restored_b.file_path, orig_b);

        // 未知 ID 返回可读错误
        let err = reloaded.move_to_trash(999_999).expect_err("未知 ID 应报错");
        assert!(err.contains("未找到"), "unexpected err: {err}");
        let err = reloaded
            .restore_from_trash(999_999)
            .expect_err("未知 ID 应报错");
        assert!(err.contains("未找到"), "unexpected err: {err}");

        // 最终重载：两条记录均为 active 且位于原路径
        let final_store = RecordingStore::load_from_dir(root.clone());
        assert_eq!(final_store.active_entries().count(), 2);
        assert_eq!(final_store.trashed_entries().count(), 0);
        assert!(is_indexed(&final_store, &file_a));
        assert!(is_indexed(&final_store, &file_b));
        assert!(
            final_store
                .active_entries()
                .all(|e| !e.trashed && e.trashed_from.is_none())
        );
    }

    #[test]
    fn missing_files_are_tolerated_or_reported() {
        let temp = TempRoot::new("missing");
        let root = temp.store_root();
        let save_dir = temp.save_dir();
        let mut store = RecordingStore::load_from_dir(root.clone());

        // move_to_trash：文件缺失 -> Err，记录保持 active 且索引不变
        let gone_file = save_dir.join("gone.mp4");
        write_file(&gone_file, b"gone");
        let gone_id = store
            .record_file(&gone_file, 5, 0.2)
            .expect("登记 gone 失败");
        fs::remove_file(&gone_file).expect("删除 gone 文件失败");
        let err = store.move_to_trash(gone_id).expect_err("文件缺失应报错");
        assert!(err.contains("不存在"), "unexpected err: {err}");
        assert_eq!(store.active_entries().count(), 1);
        assert_eq!(store.trashed_entries().count(), 0);
        assert!(
            store
                .active_entries()
                .all(|e| e.id == gone_id && !e.trashed)
        );

        // restore_from_trash：回收站文件缺失 -> Err，记录保持 trashed
        let restore_file = save_dir.join("restore_missing.mp4");
        write_file(&restore_file, b"abc");
        let restore_id = store
            .record_file(&restore_file, 5, 0.2)
            .expect("登记 restore_missing 失败");
        store.move_to_trash(restore_id).expect("移入回收站失败");
        let restore_trash = entry_by_id(&store, restore_id).file_path.clone();
        fs::remove_file(&restore_trash).expect("删除回收站文件失败");
        let err = store
            .restore_from_trash(restore_id)
            .expect_err("回收站文件缺失应报错");
        assert!(err.contains("不存在"), "unexpected err: {err}");
        assert_eq!(store.trashed_entries().count(), 1);
        assert!(
            store
                .trashed_entries()
                .all(|e| e.id == restore_id && e.trashed)
        );

        // delete_permanently：文件已被外部删除 -> 忽略缺失，仍从索引移除
        let deleted_file = save_dir.join("deleted.mp4");
        write_file(&deleted_file, b"xyz");
        let deleted_id = store
            .record_file(&deleted_file, 5, 0.2)
            .expect("登记 deleted 失败");
        fs::remove_file(&deleted_file).expect("删除 deleted 文件失败");
        store
            .delete_permanently(deleted_id)
            .expect("删除缺失文件应成功");
        assert!(!is_indexed(&store, &save_dir.join("deleted.mp4")));
        assert!(store.active_entries().all(|e| e.id != deleted_id));

        // empty_trash：回收站文件缺失 -> 忽略并清空记录
        let t1 = save_dir.join("t1.mp4");
        write_file(&t1, b"t1");
        let t1_id = store.record_file(&t1, 1, 0.1).expect("登记 t1 失败");
        store.move_to_trash(t1_id).expect("t1 移入回收站失败");
        let t1_trash = entry_by_id(&store, t1_id).file_path.clone();
        fs::remove_file(&t1_trash).expect("删除 t1 回收站文件失败");
        store
            .empty_trash()
            .expect("回收站文件缺失时 empty_trash 应容忍");
        assert_eq!(store.trashed_entries().count(), 0);
        assert!(
            store
                .active_entries()
                .all(|e| e.id != restore_id && e.id != t1_id)
        );
        // 仅剩本就缺失文件的 gone 记录仍为 active
        assert_eq!(store.active_entries().count(), 1);
        assert_eq!(store.active_entries().next().map(|e| e.id), Some(gone_id));

        // remove_entry 清理缺失文件记录：只移除索引，不触碰磁盘
        store.remove_entry(gone_id);
        assert!(!is_indexed(&store, &save_dir.join("gone.mp4")));
        assert_eq!(store.active_entries().count(), 0);

        let reloaded = RecordingStore::load_from_dir(root.clone());
        assert_eq!(reloaded.active_entries().count(), 0);
        assert_eq!(reloaded.trashed_entries().count(), 0);
    }

    #[test]
    fn delete_empty_trash_and_remove_entry() {
        let temp = TempRoot::new("delete");
        let root = temp.store_root();
        let save_dir = temp.save_dir();
        let mut store = RecordingStore::load_from_dir(root.clone());

        let mut paths = Vec::new();
        let mut ids = Vec::new();
        for name in ["f1.mp4", "f2.mp4", "f3.gif", "f4.mp4", "f5.mp4"] {
            let p = save_dir.join(name);
            write_file(&p, name.as_bytes());
            let id = store.record_file(&p, 3, 0.3).expect("登记测试录屏失败");
            paths.push(p);
            ids.push(id);
        }
        assert_eq!(store.active_entries().count(), 5);

        // 彻底删除 active 条目：删除文件并移除索引
        store
            .delete_permanently(ids[0])
            .expect("彻底删除 active 条目失败");
        assert!(!paths[0].exists(), "文件应被删除");
        assert!(store.active_entries().all(|e| e.id != ids[0]));
        assert_eq!(store.active_entries().count(), 4);

        // 未知 ID 返回可读错误
        let err = store
            .delete_permanently(123_456)
            .expect_err("未知 ID 应报错");
        assert!(err.contains("未找到"), "unexpected err: {err}");
        assert_eq!(store.active_entries().count(), 4);

        // 彻底删除回收站条目：删除回收站文件并移除索引
        store.move_to_trash(ids[1]).expect("移入回收站失败");
        let trash_path = entry_by_id(&store, ids[1]).file_path.clone();
        store
            .delete_permanently(ids[1])
            .expect("彻底删除回收站条目失败");
        assert!(!trash_path.exists(), "回收站文件应被删除");
        assert_eq!(store.trashed_entries().count(), 0);
        assert_eq!(store.active_entries().count(), 3);

        // 清空回收站：删除所有 trashed 文件与记录，保留 active 记录及其磁盘文件
        store.move_to_trash(ids[2]).expect("移入回收站失败");
        store.move_to_trash(ids[3]).expect("移入回收站失败");
        let trashed_paths: Vec<PathBuf> = store
            .trashed_entries()
            .map(|e| e.file_path.clone())
            .collect();
        assert_eq!(trashed_paths.len(), 2);
        store.empty_trash().expect("清空回收站失败");
        assert_eq!(store.trashed_entries().count(), 0);
        assert_eq!(store.active_entries().count(), 1);
        for p in &trashed_paths {
            assert!(!p.exists(), "回收站文件应被删除: {}", p.display());
        }
        assert!(paths[4].exists(), "active 文件必须保留");
        assert!(store.active_entries().all(|e| e.id == ids[4]));
        store.empty_trash().expect("清空空回收站也应成功");

        // remove_entry：只移除索引，不删除磁盘文件
        let keep_file = save_dir.join("keep.mp4");
        write_file(&keep_file, b"keep");
        let keep_id = store
            .record_file(&keep_file, 2, 0.2)
            .expect("登记 keep 失败");
        store.remove_entry(keep_id);
        assert!(keep_file.exists(), "remove_entry 不应删除磁盘文件");
        assert!(store.active_entries().all(|e| e.id != keep_id));
        assert_eq!(store.active_entries().count(), 1);

        // 缺失文件清理走 remove_entry：只删索引，不删除（已不存在的）文件
        store.remove_entry(ids[4]);
        assert!(paths[4].exists());
        assert_eq!(store.active_entries().count(), 0);
        store.remove_entry(987_654); // 未知 ID：无操作、不 panic
        assert_eq!(store.active_entries().count(), 0);

        // 索引已持久化
        let reloaded = RecordingStore::load_from_dir(root.clone());
        assert_eq!(reloaded.active_entries().count(), 0);
        assert_eq!(reloaded.trashed_entries().count(), 0);

        // 回收站目录已清空
        let trash_dir = root.join("trash");
        assert!(trash_dir.is_dir());
        assert_eq!(
            fs::read_dir(&trash_dir)
                .expect("读取回收站目录失败")
                .count(),
            0
        );
    }

    #[test]
    fn corrupt_index_falls_back_to_empty_and_next_id_is_safe() {
        let temp = TempRoot::new("corrupt");
        let root = temp.store_root();
        let save_dir = temp.save_dir();
        let index_path = root.join(INDEX_FILE_NAME);

        // 索引不存在：空索引，且 load 不应创建目录/文件
        let store = RecordingStore::load_from_dir(root.clone());
        assert_eq!(store.active_entries().count(), 0);
        assert_eq!(store.trashed_entries().count(), 0);
        assert!(!root.exists(), "load_from_dir 不应创建目录");
        // save_index 可显式创建目录并写入索引
        store.save_index().expect("save_index 应创建目录并写入索引");
        assert!(index_path.exists());

        // 无效 TOML：回退为空索引
        fs::write(&index_path, "this is not valid toml [[[").expect("写入损坏索引失败");
        let mut store = RecordingStore::load_from_dir(root.clone());
        assert_eq!(store.active_entries().count(), 0);
        assert_eq!(store.trashed_entries().count(), 0);

        // 损坏后仍可正常新增并保存，新 ID 从 1 开始
        let file = save_dir.join("after_corrupt.mp4");
        write_file(&file, b"ok");
        let id = store
            .record_file(&file, 7, 0.7)
            .expect("损坏索引后新增应成功");
        assert_eq!(id, 1);
        let reloaded = RecordingStore::load_from_dir(root.clone());
        assert_eq!(reloaded.active_entries().count(), 1);
        assert!(
            reloaded
                .active_entries()
                .any(|e| e.id == id && e.frames == 7)
        );

        // 结构错误（字段类型不对）：同样回退为空
        fs::write(&index_path, "next_id = \"oops\"\nentries = []\n").expect("写入错误结构索引失败");
        let broken = RecordingStore::load_from_dir(root.clone());
        assert_eq!(broken.active_entries().count(), 0);
        assert_eq!(broken.trashed_entries().count(), 0);

        // 索引中 next_id 小于已有最大 ID 时，新 ID 不应与已有记录冲突
        let manual_entry = RecordingEntry {
            id: 5,
            created_at: 1_700_000_000,
            display_time: "2023-11-14 22:13:20".to_string(),
            file_path: normalize_path(&file),
            format: "mp4".to_string(),
            size_bytes: 2,
            frames: 0,
            duration_secs: 0.0,
            trashed: false,
            trashed_from: None,
        };
        let index = RecordingIndexFile {
            next_id: 1,
            entries: vec![manual_entry],
        };
        fs::write(
            &index_path,
            toml::to_string_pretty(&index).expect("序列化手工索引失败"),
        )
        .expect("写入手工索引失败");
        let mut store = RecordingStore::load_from_dir(root.clone());
        assert_eq!(store.active_entries().count(), 1);
        let new_file = save_dir.join("next_id.mp4");
        write_file(&new_file, b"next");
        let new_id = store
            .record_file(&new_file, 1, 0.1)
            .expect("登记 next_id 失败");
        assert_eq!(new_id, 6, "新 ID 应大于已有最大 ID 5");
        let reloaded = RecordingStore::load_from_dir(root.clone());
        assert_eq!(reloaded.active_entries().count(), 2);
        assert!(reloaded.active_entries().any(|e| e.id == 5));
        assert!(reloaded.active_entries().any(|e| e.id == 6));

        // load_default 指向默认数据目录（只读，不写入用户数据）
        let default_store = RecordingStore::load_default();
        let expected_root = AppConfig::recordings_dir();
        assert_eq!(default_store.root_dir(), expected_root.as_path());
    }
}
