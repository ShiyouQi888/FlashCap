//! 滚动长截图拼接回归工具。
//! 用合成文档驱动 ScrollStitcher，验证短图 / 长图 / 大步幅 / 高度上限场景下
//! 拼接结果与原文档逐行一致。运行：`cargo run --bin stitch_probe`
#[path = "../core/scroll_stitch.rs"]
mod scroll_stitch;

use image::{Rgba, RgbaImage};
use scroll_stitch::{ScrollStitcher, StitchPushResult};

fn make_doc(w: u32, h: u32, aperiodic: bool) -> RgbaImage {
    let mut doc = RgbaImage::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let px = if aperiodic {
                let hsh = |v: u32| -> u8 { ((v.wrapping_mul(2654435761)) >> 24) as u8 };
                Rgba([
                    hsh(y ^ x.wrapping_mul(7)),
                    hsh(y.wrapping_mul(3) ^ x),
                    hsh(y ^ x.wrapping_mul(13)),
                    255,
                ])
            } else {
                let band = (y / 12) % 7;
                Rgba([
                    ((y * 5 + band * 31) % 255) as u8,
                    (((y + x / 3) * 3 + band * 17) % 255) as u8,
                    ((y * 7 + (x % 17) * 11) % 255) as u8,
                    255,
                ])
            };
            doc.put_pixel(x, y, px);
        }
    }
    doc
}

fn slice(doc: &RgbaImage, y0: u32, h: u32) -> RgbaImage {
    image::imageops::crop_imm(doc, 0, y0, doc.width(), h).to_image()
}

fn row_mae(a: &RgbaImage, ay: u32, b: &RgbaImage, by: u32) -> f32 {
    let mut sum = 0u64;
    let mut cnt = 0u64;
    for x in (0..a.width()).step_by(7) {
        let pa = a.get_pixel(x, ay).0;
        let pb = b.get_pixel(x, by).0;
        sum += pa[0].abs_diff(pb[0]) as u64
            + pa[1].abs_diff(pb[1]) as u64
            + pa[2].abs_diff(pb[2]) as u64;
        cnt += 3;
    }
    sum as f32 / cnt.max(1) as f32
}

/// 返回错误行数；同时打印场景摘要。
fn run(name: &str, doc_h: u32, frame_h: u32, step: u32, max_frames: usize, aperiodic: bool) -> u32 {
    let doc = make_doc(200, doc_h, aperiodic);
    let mut st = ScrollStitcher::new();
    let mut pushed = 0usize;
    let mut y0 = 0u32;
    for _ in 0..max_frames {
        if y0 + frame_h > doc_h {
            break;
        }
        match st.push_frame(slice(&doc, y0, frame_h)) {
            StitchPushResult::Appended => pushed += 1,
            StitchPushResult::NoChange
            | StitchPushResult::MaxHeightReached
            | StitchPushResult::UnreliableMatch => break,
        }
        y0 += step;
    }
    let img = st.current_image().unwrap();
    let cmp_h = img.height().min(doc_h);
    let wrong = (0..cmp_h).filter(|&y| row_mae(img, y, &doc, y) > 20.0).count() as u32;
    println!(
        "{name}: frames={pushed} height={} wrong={wrong}/{cmp_h} lowconf={}",
        img.height(),
        st.has_low_confidence_seams()
    );
    wrong
}

fn main() {
    let mut failed = 0;
    // 正常滚动：短图 / 多帧长图 / 大步幅 / 整屏 / 超高度上限，全部应逐行正确。
    for (name, doc_h, frame_h, step, frames) in [
        ("short", 420, 200, 100, 3),
        ("medium", 2400, 400, 120, 20),
        ("long-300", 6000, 500, 300, 25),
        ("long-120", 6000, 500, 120, 50),
        ("height-limit", 20000, 600, 200, 100),
        ("big-step-400", 6000, 500, 400, 20),
        ("big-step-450", 6000, 500, 450, 20),
        ("fullscreen", 12000, 1080, 900, 15),
    ] {
        if run(name, doc_h, frame_h, step, frames, false) > 0 {
            failed += 1;
        }
    }
    // 非周期纹理：极端步幅下应「正确停止」而非错误拼接。
    for (name, doc_h, frame_h, step, frames) in [
        ("aperiodic-big-step", 6000, 500, 480, 20),
        ("aperiodic-long", 8000, 500, 300, 30),
    ] {
        if run(name, doc_h, frame_h, step, frames, true) > 0 {
            failed += 1;
        }
    }
    if failed > 0 {
        panic!("{failed} stitching regression scenario(s) failed");
    }
    println!("all stitching regression scenarios passed");
}
