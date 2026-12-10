use rune::Icon;

pub const MARK: Icon = Icon {
    name: "mend-mark",
    view: 32.0,
    body: concat!(
        r#"<path d="M6.5 8H7V24H6.5A3.5 3.5 0 0 1 3 20.5V11.5A3.5 3.5 0 0 1 6.5 8Z" fill="currentColor"/>"#,
        r#"<path d="M12.6 8H25.5A3.5 3.5 0 0 1 29 11.5V20.5A3.5 3.5 0 0 1 25.5 24H12.6Z" fill="currentColor"/>"#,
        r#"<rect x="8.5" y="2.7" width="2.6" height="26.6" rx="1.3" fill="currentColor"/>"#,
    ),
};

pub fn tray_pixels(size: u32, ink: u8) -> Vec<u8> {
    let mut rgba = Vec::with_capacity((size * size * 4) as usize);
    let scale = size as f32 / 32.0;
    let inv = 32.0 / size as f32;
    for y in 0..size {
        let v = (y as f32 + 0.5) * inv;
        for x in 0..size {
            let u = (x as f32 + 0.5) * inv;
            let dist = mark_sdf(u, v);
            let alpha = (0.5 - dist * scale).clamp(0.0, 1.0);
            rgba.extend_from_slice(&[ink, ink, ink, (alpha * 255.0).round() as u8]);
        }
    }
    rgba
}

fn mark_sdf(u: f32, v: f32) -> f32 {
    let block = sd_rounded_box(u - 16.0, v - 16.0, 13.0, 8.0, 3.5);
    let channel = (u - 9.8).abs() - 2.8;
    let highlight = block.max(-channel);
    let cy = v.clamp(4.0, 28.0);
    let caret = ((u - 9.8).powi(2) + (v - cy).powi(2)).sqrt() - 1.3;
    highlight.min(caret)
}

fn sd_rounded_box(px: f32, py: f32, bx: f32, by: f32, r: f32) -> f32 {
    let qx = px.abs() - bx + r;
    let qy = py.abs() - by + r;
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    let inside = qx.max(qy).min(0.0);
    outside + inside - r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mark_keeps_its_area_at_every_size() {
        let covered = |size: u32| {
            let pixels = tray_pixels(size, 255);
            let ink: u32 = pixels.chunks(4).map(|pixel| u32::from(pixel[3])).sum();
            ink as f32 / (255 * size * size) as f32
        };
        let reference = covered(32);
        for size in [22, 44, 64] {
            let share = covered(size);
            assert!(
                (share - reference).abs() < 0.01,
                "{size} px covers {share} of the bar against {reference}"
            );
        }
    }

    #[test]
    fn a_retina_icon_keeps_the_mark_centred_and_clear_of_the_corners() {
        let pixels = tray_pixels(44, 255);
        assert_eq!(pixels.len(), 44 * 44 * 4);
        let alpha = |x: u32, y: u32| pixels[((y * 44 + x) * 4 + 3) as usize];
        assert_eq!(alpha(0, 0), 0, "the corner stays clear");
        assert_eq!(alpha(43, 43), 0, "the far corner stays clear");
        assert_eq!(alpha(7, 2), 0, "above the mark stays clear");
        assert!(alpha(7, 22) > 200, "the left highlight block is solid");
        assert!(alpha(13, 22) > 200, "the caret sits in the channel");
        assert!(alpha(27, 22) > 200, "the right highlight block is solid");
    }
}
