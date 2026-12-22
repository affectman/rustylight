//! The metrics panel and notices as pixels. A thread of its own lays the text out: the first
//! text makes it look through the fonts of the system, and neither the decoder nor the
//! player's loop can wait for that.
use parley::{
    FontContext, FontFamily, GenericFamily, LayoutContext, PositionedLayoutItem, StyleProperty,
};
use std::sync::{Arc, Mutex, mpsc};
use swash::{
    FontRef,
    scale::{Render, ScaleContext, Source, StrikeWith, image::Content},
};

/// Premultiplied RGBA from the window's corner, the margin included; empty hides the panel.
#[derive(Default)]
pub(super) struct Picture {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) pixels: Vec<u8>,
}

type Request = (String, (i32, i32));

pub(super) struct Panel {
    /// Without a thread there is no panel, and the stream goes on.
    requests: Option<mpsc::Sender<Request>>,
    made: Arc<Mutex<Option<Picture>>>,
}

impl Panel {
    pub(super) fn start() -> Self {
        let made = Arc::new(Mutex::new(None));
        let (requests, received) = mpsc::channel::<Request>();
        let result = made.clone();
        let thread = std::thread::Builder::new()
            .name("stream-panel".into())
            .spawn(move || {
                let mut artist = Artist::default();
                while let Ok(mut request) = received.recv() {
                    // Only the newest text is worth drawing.
                    while let Ok(newer) = received.try_recv() {
                        request = newer;
                    }
                    let (text, window) = request;
                    let picture = artist.draw(&text, window);
                    *result.lock().expect("panel poisoned") = Some(picture);
                }
            });
        if let Err(error) = &thread {
            eprintln!("No metrics panel: {error}");
        }
        Self {
            requests: thread.is_ok().then_some(requests),
            made,
        }
    }

    /// Asks for a picture of the text for a window of this size.
    pub(super) fn set(&self, text: &str, window: (i32, i32)) {
        if let Some(requests) = &self.requests {
            let _ = requests.send((text.to_owned(), window));
        }
    }

    /// A picture finished since the last call.
    pub(super) fn take(&self) -> Option<Picture> {
        self.made.lock().expect("panel poisoned").take()
    }
}

/// The look of the panel on Windows and macOS (`windows.cpp`), in pixels of a 1080-line window.
const MARGIN: f32 = 12.0;
const PADDING: f32 = 10.0;
const WIDTH: f32 = 620.0;
const RADIUS: f32 = 7.0;
const TEXT_SIZE: f32 = 16.0;
const BACKGROUND: [f32; 4] = [10.0, 15.0, 23.0, 0.9];
const TEXT: [f32; 3] = [245.0, 247.0, 250.0];

#[derive(Default)]
struct Artist {
    fonts: FontContext,
    layouts: LayoutContext<()>,
    glyphs: ScaleContext,
}

impl Artist {
    fn draw(&mut self, text: &str, window: (i32, i32)) -> Picture {
        let window = (window.0.max(0) as f32, window.1.max(0) as f32);
        // Display densities on Linux are often made up; the window's height is not.
        let scale = (window.1 / 1080.0).clamp(1.0, 4.0);
        let (margin, padding) = ((MARGIN * scale).round(), (PADDING * scale).round());
        let width = (WIDTH * scale).min(window.0 - 2.0 * margin).floor();
        let tallest = (window.1 - 2.0 * margin).floor();
        if text.is_empty() || width <= 2.0 * padding || tallest <= 2.0 * padding {
            return Picture::default();
        }
        let mut builder = self
            .layouts
            .ranged_builder(&mut self.fonts, text, scale, true);
        builder.push_default(StyleProperty::FontSize(TEXT_SIZE));
        builder.push_default(StyleProperty::FontFamily(FontFamily::from(
            GenericFamily::Monospace,
        )));
        let mut layout = builder.build(text);
        layout.break_all_lines(None);
        let height = (layout.height() + 2.0 * padding).ceil().min(tallest);
        let mut canvas = Canvas::new((margin + width) as u32, (margin + height) as u32);
        canvas.panel(margin, width, height, RADIUS * scale);
        let clip = Clip {
            left: (margin + padding) as i32,
            top: (margin + padding) as i32,
            right: (margin + width - padding) as i32,
            bottom: (margin + height - padding) as i32,
        };
        for line in layout.lines() {
            for item in line.items() {
                let PositionedLayoutItem::GlyphRun(run) = item else {
                    continue;
                };
                let font = run.run().font();
                let Some(face) = FontRef::from_index(font.data.as_ref(), font.index as usize)
                else {
                    continue;
                };
                let mut scaler = self
                    .glyphs
                    .builder(face)
                    .size(run.run().font_size())
                    .hint(true)
                    .normalized_coords(run.run().normalized_coords().iter().map(|c| c.to_bits()))
                    .build();
                for glyph in run.positioned_glyphs() {
                    let Ok(id) = u16::try_from(glyph.id) else {
                        continue;
                    };
                    let image = Render::new(&[
                        Source::ColorOutline(0),
                        Source::ColorBitmap(StrikeWith::BestFit),
                        Source::Outline,
                    ])
                    .render(&mut scaler, id);
                    if let Some(image) = image {
                        let place = &image.placement;
                        canvas.glyph(
                            &clip,
                            clip.left + glyph.x.round() as i32 + place.left,
                            clip.top + glyph.y.round() as i32 - place.top,
                            (place.width as usize, place.height as usize),
                            &image.data,
                            image.content == Content::Color,
                        );
                    }
                }
            }
        }
        canvas.0
    }
}

struct Clip {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

struct Canvas(Picture);

impl Canvas {
    fn new(width: u32, height: u32) -> Self {
        Self(Picture {
            width,
            height,
            pixels: vec![0; width as usize * height as usize * 4],
        })
    }

    fn pixel(&mut self, x: i32, y: i32) -> &mut [u8] {
        let start = (y as usize * self.0.width as usize + x as usize) * 4;
        &mut self.0.pixels[start..start + 4]
    }

    /// The background: a rectangle with round corners, its edge smoothed over one pixel.
    fn panel(&mut self, margin: f32, width: f32, height: f32, radius: f32) {
        let half = (width / 2.0, height / 2.0);
        for y in margin as i32..self.0.height as i32 {
            for x in margin as i32..self.0.width as i32 {
                // How far the middle of the pixel is outside the rectangle.
                let beyond = |at: i32, half: f32| {
                    ((at as f32 + 0.5 - margin - half).abs() - (half - radius)).max(0.0)
                };
                let outside = beyond(x, half.0).hypot(beyond(y, half.1)) - radius;
                let alpha = BACKGROUND[3] * (0.5 - outside).clamp(0.0, 1.0);
                let pixel = self.pixel(x, y);
                for (channel, value) in pixel.iter_mut().zip(BACKGROUND) {
                    *channel = (value * alpha).round() as u8;
                }
                pixel[3] = (alpha * 255.0).round() as u8;
            }
        }
    }

    fn glyph(
        &mut self,
        clip: &Clip,
        left: i32,
        top: i32,
        (width, height): (usize, usize),
        data: &[u8],
        color: bool,
    ) {
        for row in 0..height {
            let y = top + row as i32;
            for column in 0..width {
                let x = left + column as i32;
                if y < clip.top || y >= clip.bottom || x < clip.left || x >= clip.right {
                    continue;
                }
                let index = row * width + column;
                let (ink, alpha) = if color {
                    let ink = &data[index * 4..index * 4 + 4];
                    (
                        [f32::from(ink[0]), f32::from(ink[1]), f32::from(ink[2])],
                        f32::from(ink[3]) / 255.0,
                    )
                } else {
                    (TEXT, f32::from(data[index]) / 255.0)
                };
                let pixel = self.pixel(x, y);
                for (channel, value) in pixel.iter_mut().zip([ink[0], ink[1], ink[2], 255.0]) {
                    *channel = (value * alpha + f32::from(*channel) * (1.0 - alpha)).round() as u8;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_background_has_round_corners_and_a_margin() {
        let mut canvas = Canvas::new(112, 72);
        canvas.panel(12.0, 100.0, 60.0, 7.0);
        assert_eq!(canvas.pixel(5, 5), [0; 4]);
        assert_eq!(canvas.pixel(12, 12), [0; 4], "the corner is cut");
        assert_eq!(canvas.pixel(60, 40), [9, 14, 21, 230]);
        assert_eq!(canvas.pixel(111, 40), [9, 14, 21, 230]);
    }

    #[test]
    fn glyphs_stay_inside_the_padding() {
        let mut canvas = Canvas::new(40, 40);
        let clip = Clip {
            left: 10,
            top: 10,
            right: 20,
            bottom: 20,
        };
        canvas.glyph(&clip, 15, 15, (10, 10), &[255; 100], false);
        assert_eq!(canvas.pixel(15, 15), [245, 247, 250, 255]);
        assert_eq!(canvas.pixel(20, 15), [0; 4]);
        assert_eq!(canvas.pixel(15, 20), [0; 4]);
    }

    /// Needs a font: the machine that builds the packages has one.
    #[test]
    fn text_is_drawn_and_an_empty_one_hides_the_panel() {
        let mut artist = Artist::default();
        let picture = artist.draw("60 fps · 5,2 мс\nпотери 0", (1920, 1080));
        assert_eq!(picture.width, 632);
        assert_eq!(
            picture.pixels.len(),
            picture.width as usize * picture.height as usize * 4
        );
        let bright = picture.pixels.chunks(4).filter(|p| p[0] > 200).count();
        assert!(bright > 100, "{bright} bright pixels");
        assert!(artist.draw("", (1920, 1080)).pixels.is_empty());
        assert!(artist.draw("text", (30, 30)).pixels.is_empty());
    }
}
