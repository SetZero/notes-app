//! The artwork and the icons, built into the program and decoded here.
//!
//! Slint's own image decoders (`@image-url`) come with a renderer, and
//! which renderer runs is up to the app that builds the shell; the shell
//! itself stays free of one. So the PNGs are decoded with `png` and the SVGs
//! (Tabler icons, the seal) are drawn with `resvg`, both plain Rust that
//! builds for every target. The window colours the icons itself
//! (`colorize`), so one bitmap serves day and night.

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

const BANNER_DAY: &[u8] = include_bytes!("../ui/art/banner-day.png");
const BANNER_NIGHT: &[u8] = include_bytes!("../ui/art/banner-night.png");
const EMPTY: &[u8] = include_bytes!("../ui/art/empty.png");
const ICON: &[u8] = include_bytes!("../ui/art/icon.png");
const SEAL: &[u8] = include_bytes!("../ui/art/seal.svg");

/// Pixels of an icon bitmap. Icons are shown at 12 to 20 logical pixels;
/// this leaves room for screens with a scale factor up to 3.
const ICON_PIXELS: u32 = 56;
const SEAL_PIXELS: u32 = 96;

/// Declares the icon files; each field is named after the setter of the
/// `Icons` global that receives it.
macro_rules! icons {
    ($($name:ident => $file:literal),* $(,)?) => {
        pub struct IconSet {
            $(pub $name: Image,)*
        }

        pub fn icons() -> IconSet {
            IconSet {
                $($name: icon(include_bytes!(concat!("../ui/icons/", $file, ".svg"))),)*
            }
        }

        impl IconSet {
            pub fn install(self, icons: &crate::ui::Icons<'_>) {
                $(icons.$name(self.$name);)*
            }
        }

        #[cfg(test)]
        pub const ICON_FILES: &[&[u8]] = &[$(include_bytes!(concat!("../ui/icons/", $file, ".svg"))),*];
    };
}

icons! {
    set_calendar => "calendar",
    set_check => "check",
    set_checkbox => "checkbox",
    set_chevron_down => "chevron-down",
    set_chevron_left => "chevron-left",
    set_chevron_right => "chevron-right",
    set_code => "code",
    set_corner_down_left => "corner-down-left",
    set_devices => "devices",
    set_dots => "dots",
    set_file_text => "file-text",
    set_files => "files",
    set_folder => "folder",
    set_grip => "grip-vertical",
    set_hash => "hash",
    set_heading => "heading",
    set_info => "info-circle",
    set_key => "key",
    set_link => "link",
    set_list => "list",
    set_list_details => "list-details",
    set_list_numbers => "list-numbers",
    set_lock => "lock",
    set_logout => "logout",
    set_menu => "menu-2",
    set_minus => "minus",
    set_moon => "moon",
    set_paperclip => "paperclip",
    set_pilcrow => "pilcrow",
    set_pin => "pin",
    set_pin_filled => "pin-filled",
    set_plus => "plus",
    set_qrcode => "qrcode",
    set_quote => "quote",
    set_search => "search",
    set_sun => "sun",
    set_graph => "topology-star-3",
    set_trash => "trash",
    set_x => "x",
}

pub struct Art {
    pub banner_day: Image,
    pub banner_night: Image,
    pub empty: Image,
    pub icon: Image,
    pub seal: Image,
}

pub fn load() -> Art {
    Art {
        banner_day: png_image(BANNER_DAY),
        banner_night: png_image(BANNER_NIGHT),
        empty: png_image(EMPTY),
        icon: png_image(ICON),
        seal: svg_image(SEAL, SEAL_PIXELS, None),
    }
}

/// An icon: Tabler draws with a 2 px stroke on 24 px; the web app uses 1.75.
fn icon(svg: &[u8]) -> Image {
    svg_image(
        svg,
        ICON_PIXELS,
        Some(("stroke-width=\"2\"", "stroke-width=\"1.75\"")),
    )
}

/// An empty image if the file cannot be read: the app works without art.
fn png_image(png_bytes: &[u8]) -> Image {
    match rgba(png_bytes) {
        Some(buffer) => Image::from_rgba8(buffer),
        None => Image::default(),
    }
}

fn svg_image(svg: &[u8], pixels: u32, replace: Option<(&str, &str)>) -> Image {
    match render_svg(svg, pixels, replace) {
        Some(buffer) => Image::from_rgba8(buffer),
        None => Image::default(),
    }
}

fn render_svg(
    svg: &[u8],
    pixels: u32,
    replace: Option<(&str, &str)>,
) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let mut text = std::str::from_utf8(svg).ok()?.to_string();
    if let Some((from, to)) = replace {
        text = text.replacen(from, to, 1);
    }
    let tree = resvg::usvg::Tree::from_str(&text, &resvg::usvg::Options::default()).ok()?;
    let size = tree.size();
    let scale = pixels as f32 / size.width().max(size.height());
    let width = (size.width() * scale).round().max(1.0) as u32;
    let height = (size.height() * scale).round().max(1.0) as u32;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height)?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
    for (target, pixel) in buffer.make_mut_slice().iter_mut().zip(pixmap.pixels()) {
        let color = pixel.demultiply();
        *target = Rgba8Pixel::new(color.red(), color.green(), color.blue(), color.alpha());
    }
    Some(buffer)
}

fn rgba(png_bytes: &[u8]) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(png_bytes));
    decoder.set_transformations(
        png::Transformations::EXPAND | png::Transformations::STRIP_16 | png::Transformations::ALPHA,
    );
    let mut reader = decoder.read_info().ok()?;
    let mut data = vec![0; reader.output_buffer_size()?];
    let frame = reader.next_frame(&mut data).ok()?;
    let data = &data[..frame.buffer_size()];
    let pixels: Vec<u8> = match frame.color_type {
        png::ColorType::Rgba => data.to_vec(),
        png::ColorType::GrayscaleAlpha => data
            .chunks_exact(2)
            .flat_map(|ga| [ga[0], ga[0], ga[0], ga[1]])
            .collect(),
        _ => return None,
    };
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(frame.width, frame.height);
    let target = buffer.make_mut_bytes();
    if target.len() != pixels.len() {
        return None;
    }
    target.copy_from_slice(&pixels);
    Some(buffer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pictures_decode() {
        for bytes in [BANNER_DAY, BANNER_NIGHT, EMPTY, ICON] {
            let buffer = rgba(bytes).expect("decodes");
            assert!(buffer.width() > 0 && buffer.height() > 0);
        }
    }

    #[test]
    fn every_icon_draws_something() {
        for svg in ICON_FILES.iter().chain([&SEAL]) {
            let buffer = render_svg(svg, ICON_PIXELS, None).expect("renders");
            assert!(
                buffer.as_bytes().chunks_exact(4).any(|p| p[3] > 0),
                "an icon came out empty"
            );
        }
    }
}
