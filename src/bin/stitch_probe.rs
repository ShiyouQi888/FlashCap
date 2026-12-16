//! 滚动长截图拼接回归工具。运行：`cargo run --bin stitch_probe`
#[allow(dead_code)]
#[path = "../core/scroll_stitch.rs"]
mod scroll_stitch;

use image::{Rgba, RgbaImage};
use scroll_stitch::{ScrollStitcher, StitchPushResult};

/// 网页式文档：大量留白 + 重复卡片块，接近真实网页的弱纹理特征。
fn make_web_doc(w: u32, h: u32) -> RgbaImage {
    let mut doc = RgbaImage::from_pixel(w, h, Rgba([250, 250, 250, 255]));
    let mut y = 0u32;
    let mut block = 0u32;
    while y < h {
        let kind = block % 5;
        let bh = match kind {
            0 => 120,
            1 | 2 => 180,
            3 => 260,
            _ => 90,
        };
        let draw_h = bh.min(h - y);
        for yy in 0..draw_h {
            for x in 0..w {
                let px = match kind {
                    0 => {
                        if (x / 12) % 3 == 0 && x < w / 2 && yy % 30 >= 8 && yy % 30 < 22 {
                            Rgba([40, 44, 52, 255])
                        } else {
                            Rgba([250, 250, 250, 255])
                        }
                    }
                    1 | 2 | 4 => {
                        let in_card = x > 40 && x < w - 40 && yy > 10 && yy < draw_h - 10;
                        if in_card {
                            if yy < 12 || yy > draw_h - 13 || x < 46 || x > w - 47 {
                                Rgba([210, 216, 226, 255])
                            } else if (yy / 22) % 2 == 0 && x < w - 80 && (x / 9) % 4 != 0 {
                                Rgba([230, 233, 238, 255])
                            } else {
                                Rgba([255, 255, 255, 255])
                            }
                        } else {
                            Rgba([248, 248, 250, 255])
                        }
                    }
                    _ => Rgba([250, 250, 250, 255]),
                };
                doc.put_pixel(x, y + yy, px);
            }
        }
        y += bh;
        block += 1;
    }
    doc
}

fn make_patterned(w: u32, h: u32) -> RgbaImage {
    let mut doc = RgbaImage::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let band = (y / 12) % 7;
            doc.put_pixel(
                x,
                y,
                Rgba([
                    ((y * 5 + band * 31) % 255) as u8,
                    (((y + x / 3) * 3 + band * 17) % 255) as u8,
                    ((y * 7 + (x % 17) * 11) % 255) as u8,
                    255,
                ]),
            );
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
    for x in (0..a.width()).step_by(5) {
        let pa = a.get_pixel(x, ay).0;
        let pb = b.get_pixel(x, by).0;
        sum += pa[0].abs_diff(pb[0]) as u64
            + pa[1].abs_diff(pb[1]) as u64
            + pa[2].abs_diff(pb[2]) as u64;
        cnt += 3;
    }
    sum as f32 / cnt.max(1) as f32
}

fn run(
    name: &str,
    doc: &RgbaImage,
    frame_h: u32,
    notches: Option<u32>,
    hint: Option<u32>,
    step: u32,
    max_frames: usize,
) -> u32 {
    let mut st = ScrollStitcher::new();
    let mut y0 = 0u32;
    let mut pushed = 0usize;
    for _ in 0..max_frames {
        if y0 + frame_h > doc.height() {
            break;
        }
        match st.push_frame_with_hint(slice(doc, y0, frame_h), notches, hint) {
            StitchPushResult::Appended => pushed += 1,
            StitchPushResult::NoChange
            | StitchPushResult::MaxHeightReached
            | StitchPushResult::UnreliableMatch => break,
        }
        y0 += step;
    }
    let img = st.current_image().unwrap();
    let cmp_h = img.height().min(doc.height());
    let wrong = (0..cmp_h)
        .filter(|&y| row_mae(img, y, doc, y) > 18.0)
        .count() as u32;
    println!(
        "{name}: frames={pushed} height={} wrong={wrong}/{cmp_h}",
        img.height()
    );
    wrong
}

fn main() {
    let web = make_web_doc(400, 9000);
    let pat = make_patterned(200, 6000);
    let mut failed = 0;
    // 不同滚动量（hint 已知）下拼接必须逐行正确
    if run("web-hint-100", &web, 500, None, Some(100), 100, 60) > 0 {
        failed += 1;
    }
    if run("web-hint-150", &web, 500, None, Some(150), 150, 60) > 0 {
        failed += 1;
    }
    if run("pat-hint-100", &pat, 500, None, Some(100), 100, 60) > 0 {
        failed += 1;
    }
    // 真实流程：notches=1 + 固定 100px/格 => hint 恒为 100
    if run("web-notch-real", &web, 500, Some(1), None, 100, 60) > 0 {
        failed += 1;
    }
    if failed > 0 {
        panic!("{failed} stitching regression scenario(s) failed");
    }
    println!("all stitching regression scenarios passed");
}
