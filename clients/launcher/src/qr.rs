//! QR codes for pairing: a link to the Rustyshine remote panel with the PIN filled in.
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

/// Pixels per module and the quiet zone in modules.
const SCALE: usize = 6;
const QUIET: usize = 4;

pub fn image(text: &str) -> Option<Image> {
    let code = qrcode::QrCode::new(text.as_bytes()).ok()?;
    let modules = code.width();
    let colors = code.to_colors();
    let side = (modules + 2 * QUIET) * SCALE;
    let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(side as u32, side as u32);
    let light = Rgba8Pixel::new(255, 255, 255, 255);
    let dark = Rgba8Pixel::new(0x0B, 0x0E, 0x13, 255);
    for (index, pixel) in pixels.make_mut_slice().iter_mut().enumerate() {
        let (x, y) = (index % side / SCALE, index / side / SCALE);
        let module = (x >= QUIET && y >= QUIET && x < QUIET + modules && y < QUIET + modules)
            .then(|| colors[(y - QUIET) * modules + (x - QUIET)]);
        *pixel = if module == Some(qrcode::Color::Dark) {
            dark
        } else {
            light
        };
    }
    Some(Image::from_rgba8(pixels))
}

#[cfg(test)]
mod tests {
    #[test]
    fn pairing_link_fits_a_small_code() {
        let image = super::image("https://host.lan:47990/#/pair?pin=0427").unwrap();
        let size = image.size();
        assert_eq!(size.width, size.height);
        assert!(size.width <= 50 * 6, "{size:?}");
    }
}
