//! Renders `assets/logo.svg` to the PNG and ICO files that are part of the repository.
//!
//! Run `cargo run --example render_logo` after changing the logo.

use std::error::Error;
use std::fs::File;

use image::codecs::ico::{IcoEncoder, IcoFrame};
use image::{ExtendedColorType, RgbaImage};
use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg::{Options, Tree};

fn render(tree: &Tree, size: u32) -> Option<RgbaImage> {
    let mut pixmap = Pixmap::new(size, size)?;
    let scale = size as f32 / tree.size().width();
    resvg::render(
        tree,
        Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    let pixels = pixmap
        .pixels()
        .iter()
        .flat_map(|pixel| {
            let color = pixel.demultiply();
            [color.red(), color.green(), color.blue(), color.alpha()]
        })
        .collect();
    RgbaImage::from_raw(size, size, pixels)
}

fn main() -> Result<(), Box<dyn Error>> {
    let tree = Tree::from_data(&std::fs::read("assets/logo.svg")?, &Options::default())?;
    let image = |size| render(&tree, size).ok_or("invalid size");
    image(64)?.save("assets/logo-64.png")?;
    image(256)?.save("assets/logo-256.png")?;
    let frames = [16, 20, 24, 32, 40, 48, 64, 256]
        .into_iter()
        .map(|size| {
            Ok(IcoFrame::as_png(
                image(size)?.as_raw(),
                size,
                size,
                ExtendedColorType::Rgba8,
            )?)
        })
        .collect::<Result<Vec<_>, Box<dyn Error>>>()?;
    IcoEncoder::new(File::create("assets/openapex.ico")?).encode_images(&frames)?;
    Ok(())
}
