use crate::core::config::{AppConfig, HistoryConfig};
use chrono::Local;
use image::RgbaImage;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistorySource {
    Region,
    FullScreen,
    ScrollLong,
    Pin,
}

impl HistorySource {
    pub fn label(self) -> &'static str {
        match self {
            Self::Region => "区域/窗口截图",
            Self::FullScreen => "全屏截图",
            Self::ScrollLong => "滚动长截图",
            Self::Pin => "贴图输出",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: u64,
    pub created_at: i64,
    pub display_time: String,
    pub source: HistorySource,
    pub width: u32,
    pub height: u32,
    pub image_file: String,
    pub trashed: bool,
    pub trashed_at: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct HistoryIndexFile {
    next_id: u64,
    entries: Vec<HistoryEntry>,
}

pub struct HistoryStore {
    root_dir: PathBuf,
    next_id: u64,
    pub entries: Vec<HistoryEntry>,
}

impl HistoryStore {
    pub fn load_default() -> Self {
        Self::load_from_dir(AppConfig::history_dir())
    }

    pub fn load_from_dir(root_dir: PathBuf) -> Self {
        let index_path = root_dir.join("history.toml");
        let parsed = fs::read_to_string(&index_path)
            .ok()
            .and_then(|s| toml::from_str::<HistoryIndexFile>(&s).ok())
            .unwrap_or(HistoryIndexFile {
                next_id: 1,
                entries: Vec::new(),
            });

        Self {
            root_dir,
            next_id: parsed.next_id.max(1),
            entries: parsed.entries,
        }
    }

    pub fn save_index(&self) -> Result<(), String> {
        fs::create_dir_all(&self.root_dir)
            .map_err(|e| format!("创建历史目录失败: {e}"))?;
        let data = HistoryIndexFile {
            next_id: self.next_id,
            entries: self.entries.clone(),
        };
        let text = toml::to_string_pretty(&data)
            .map_err(|e| format!("序列化历史索引失败: {e}"))?;
        fs::write(self.root_dir.join("history.toml"), text)
            .map_err(|e| format!("写入历史索引失败: {e}"))?;
        Ok(())
    }

    pub fn record(
        &mut self,
        img: &RgbaImage,
        source: HistorySource,
        cfg: &HistoryConfig,
    ) -> Result<u64, String> {
        if !cfg.enabled {
            return Ok(0);
        }
        fs::create_dir_all(&self.root_dir)
            .map_err(|e| format!("创建历史目录失败: {e}"))?;

        let id = self.next_id;
        self.next_id += 1;
        let now = Local::now();
        let filename = format!("shot_{id}_{}.png", now.format("%Y%m%d_%H%M%S"));
        let img_path = self.root_dir.join(&filename);
        img.save_with_format(&img_path, image::ImageFormat::Png)
            .map_err(|e| format!("保存历史快照失败: {e}"))?;

        let entry = HistoryEntry {
            id,
            created_at: now.timestamp(),
            display_time: now.format("%Y-%m-%d %H:%M:%S").to_string(),
            source,
            width: img.width(),
            height: img.height(),
            image_file: filename,
            trashed: false,
            trashed_at: None,
        };
        self.entries.insert(0, entry);
        self.prune(cfg);
        self.save_index()?;
        Ok(id)
    }

    pub fn prune(&mut self, cfg: &HistoryConfig) {
        let now_ts = Local::now().timestamp();
        let max_age_secs = (cfg.retention_days.max(1) as i64) * 86_400;

        let mut kept = Vec::with_capacity(self.entries.len());
        let mut active_count = 0usize;

        for entry in self.entries.drain(..) {
            let expired = now_ts.saturating_sub(entry.created_at) > max_age_secs;
            let over_limit = if !entry.trashed {
                active_count += 1;
                active_count > cfg.max_items.max(1)
            } else {
                false
            };

            if expired || over_limit {
                let _ = fs::remove_file(self.root_dir.join(&entry.image_file));
            } else {
                kept.push(entry);
            }
        }
        self.entries = kept;
    }

    pub fn load_image(&self, entry: &HistoryEntry) -> Result<RgbaImage, String> {
        let path = self.image_path(entry);
        image::open(&path)
            .map(|d| d.to_rgba8())
            .map_err(|e| format!("读取历史图片失败: {e}"))
    }

    /// 历史截图快照在磁盘上的完整路径（用于在文件管理器中定位/打开所在文件夹）。
    pub fn image_path(&self, entry: &HistoryEntry) -> PathBuf {
        self.root_dir.join(&entry.image_file)
    }

    pub fn move_to_trash(&mut self, id: u64) {
        let now_ts = Local::now().timestamp();
        if let Some(e) = self.entries.iter_mut().find(|e| e.id == id) {
            e.trashed = true;
            e.trashed_at = Some(now_ts);
        }
        let _ = self.save_index();
    }

    pub fn restore_from_trash(&mut self, id: u64) {
        if let Some(e) = self.entries.iter_mut().find(|e| e.id == id) {
            e.trashed = false;
            e.trashed_at = None;
        }
        let _ = self.save_index();
    }

    pub fn delete_permanently(&mut self, id: u64) {
        if let Some(idx) = self.entries.iter().position(|e| e.id == id) {
            let removed = self.entries.remove(idx);
            let _ = fs::remove_file(self.root_dir.join(&removed.image_file));
            let _ = self.save_index();
        }
    }

    pub fn empty_trash(&mut self) {
        let mut remaining = Vec::with_capacity(self.entries.len());
        for entry in self.entries.drain(..) {
            if entry.trashed {
                let _ = fs::remove_file(self.root_dir.join(&entry.image_file));
            } else {
                remaining.push(entry);
            }
        }
        self.entries = remaining;
        let _ = self.save_index();
    }

    pub fn active_entries(&self) -> impl Iterator<Item = &HistoryEntry> {
        self.entries.iter().filter(|e| !e.trashed)
    }

    pub fn trashed_entries(&self) -> impl Iterator<Item = &HistoryEntry> {
        self.entries.iter().filter(|e| e.trashed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn test_history_record_trash_restore_and_eviction() {
        let temp_dir = std::env::temp_dir().join(format!(
            "flashcap_hist_test_{}_{}",
            std::process::id(),
            Local::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let mut store = HistoryStore::load_from_dir(temp_dir.clone());
        let cfg = HistoryConfig {
            enabled: true,
            max_items: 2,
            retention_days: 30,
        };
        let img = RgbaImage::from_pixel(32, 24, Rgba([10, 20, 30, 255]));

        let id1 = store.record(&img, HistorySource::Region, &cfg).unwrap();
        let id2 = store.record(&img, HistorySource::FullScreen, &cfg).unwrap();
        let id3 = store.record(&img, HistorySource::ScrollLong, &cfg).unwrap();

        // max_items = 2 evicts id1
        assert_eq!(store.active_entries().count(), 2);
        assert!(store.entries.iter().all(|e| e.id != id1));

        // Trash & restore id2
        store.move_to_trash(id2);
        assert_eq!(store.active_entries().count(), 1);
        assert_eq!(store.trashed_entries().count(), 1);
        store.restore_from_trash(id2);
        assert_eq!(store.active_entries().count(), 2);

        // Permanent delete & empty trash
        store.move_to_trash(id3);
        store.empty_trash();
        assert_eq!(store.trashed_entries().count(), 0);
        assert_eq!(store.active_entries().count(), 1);

        let _ = fs::remove_dir_all(&temp_dir);
    }
}
