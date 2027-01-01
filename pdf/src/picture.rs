//! A photograph made small enough to look at, for Quick Look: read beside
//! the program that shows it, which is not held up by a large one, and
//! turned the way up the camera says (Exif).

use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;

/// The most pixels read at all: a picture is held whole while it is
/// read, and a small computer has to have the room.
const MOST: usize = 120_000_000;

/// The size a picture of `width` by `height` is made to fit a square of
/// `side`; its own where it does.
fn fitted(width: usize, height: usize, side: usize) -> (usize, usize) {
    let longest = width.max(height);
    if longest <= side {
        return (width, height);
    }
    let of = |n: usize| ((n * side + longest / 2) / longest).max(1);
    (of(width), of(height))
}

/// Rows taken one at a time, of `channels` bytes a pixel, each pixel of
/// what comes out the average of those it stands for.
struct Smaller {
    from: (usize, usize),
    to: (usize, usize),
    channels: usize,
    sums: Vec<u32>,
    counts: Vec<u32>,
    row: usize,
    out: Vec<u8>,
}

impl Smaller {
    fn new(from: (usize, usize), to: (usize, usize), channels: usize) -> Self {
        Smaller {
            from,
            to,
            channels,
            sums: vec![0; to.0 * channels],
            counts: vec![0; to.0],
            row: 0,
            out: Vec::with_capacity(to.0 * to.1 * channels),
        }
    }

    fn take(&mut self, row: &[u8]) {
        for x in 0..self.from.0 {
            let at = x * self.to.0 / self.from.0;
            self.counts[at] += 1;
            for c in 0..self.channels {
                self.sums[at * self.channels + c] += u32::from(row[x * self.channels + c]);
            }
        }
        let line = self.row * self.to.1 / self.from.1;
        self.row += 1;
        if self.row == self.from.1 || self.row * self.to.1 / self.from.1 != line {
            for (i, sum) in self.sums.iter_mut().enumerate() {
                let count = self.counts[i / self.channels].max(1);
                self.out.push((*sum / count) as u8);
                *sum = 0;
            }
            self.counts.fill(0);
        }
    }
}

/// `saule-pdf shrink FILE SIDE OUT`: the picture FILE no larger than SIDE
/// pixels either way, as a PNG at OUT. Says the size it was, `size W H`.
pub fn shrink(file: &str, side: &str, out: &str) -> Result<(), String> {
    let side: usize = side
        .parse()
        .ok()
        .filter(|n| (16..=8192).contains(n))
        .ok_or_else(|| "How large? Give a number of pixels.".to_string())?;
    let lower = file.to_lowercase();
    let (width, height, smaller, turned) = if lower.ends_with(".png") {
        from_png(file, side)?
    } else {
        from_jpeg(file, side)?
    };
    let (w, h) = smaller.to;
    let (w, h, pixels) = upright(w, h, smaller.channels, smaller.out, turned);
    let colour = match smaller.channels {
        1 => png::ColorType::Grayscale,
        2 => png::ColorType::GrayscaleAlpha,
        3 => png::ColorType::Rgb,
        _ => png::ColorType::Rgba,
    };
    let part = format!("{out}.part");
    if let Some(folder) = Path::new(out).parent() {
        let _ = std::fs::create_dir_all(folder);
    }
    write(&part, w, h, colour, &pixels)
        .and_then(|()| std::fs::rename(&part, out).map_err(|e| e.to_string()))
        .map_err(|_| "The picture could not be written.".to_string())?;
    if turned >= 5 {
        println!("size {height} {width}");
    } else {
        println!("size {width} {height}");
    }
    Ok(())
}

fn write(path: &str, w: usize, h: usize, colour: png::ColorType, pixels: &[u8]) -> Result<(), String> {
    let file = File::create(path).map_err(|e| e.to_string())?;
    let mut encoder = png::Encoder::new(file, w as u32, h as u32);
    encoder.set_color(colour);
    encoder.set_depth(png::BitDepth::Eight);
    // Read once, straight away: quick to write before small.
    encoder.set_compression(png::Compression::Fastest);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    writer.write_image_data(pixels).map_err(|e| e.to_string())
}

type Read = (usize, usize, Smaller, u16);

fn from_png(file: &str, side: usize) -> Result<Read, String> {
    let bad = |_| "The picture may be damaged.".to_string();
    let opened = File::open(file).map_err(|_| "The file could not be read.".to_string())?;
    let mut decoder = png::Decoder::new(BufReader::new(opened));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().map_err(bad)?;
    let (width, height) = (reader.info().width as usize, reader.info().height as usize);
    if width * height > MOST {
        return Err("The picture is too large.".to_string());
    }
    let (colour, _) = reader.output_color_type();
    let channels = colour.samples();
    let mut smaller = Smaller::new((width, height), fitted(width, height, side), channels);
    if reader.info().interlaced {
        let size = reader.output_buffer_size().ok_or("The picture is too large.")?;
        let mut whole = vec![0; size];
        reader.next_frame(&mut whole).map_err(bad)?;
        for row in whole.chunks_exact(width * channels) {
            smaller.take(row);
        }
    } else {
        for _ in 0..height {
            let row = reader.next_row().map_err(bad)?.ok_or("The picture may be damaged.")?;
            smaller.take(row.data());
        }
    }
    Ok((width, height, smaller, 1))
}

fn from_jpeg(file: &str, side: usize) -> Result<Read, String> {
    let bytes = std::fs::read(file).map_err(|_| "The file could not be read.".to_string())?;
    let options = DecoderOptions::default()
        .jpeg_set_out_colorspace(ColorSpace::RGB)
        .set_max_width(65_535)
        .set_max_height(65_535);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(&bytes), options);
    let bad = |_| "The picture may be damaged.".to_string();
    decoder.decode_headers().map_err(bad)?;
    let (width, height) = decoder.dimensions().ok_or("The picture may be damaged.")?;
    if width * height > MOST {
        return Err("The picture is too large.".to_string());
    }
    let turned = decoder.exif().map_or(1, |exif| orientation(exif));
    let pixels = decoder.decode().map_err(bad)?;
    if width == 0 || height == 0 || pixels.len() != width * height * 3 {
        return Err("The picture may be damaged.".to_string());
    }
    let mut smaller = Smaller::new((width, height), fitted(width, height, side), 3);
    for row in pixels.chunks_exact(width * 3) {
        smaller.take(row);
    }
    Ok((width, height, smaller, turned))
}

/// Which way up the camera was held, from 1 to 8 as Exif counts them; 1,
/// as it lies, where nothing is said.
fn orientation(exif: &[u8]) -> u16 {
    let tiff = exif.strip_prefix(b"Exif\0\0").unwrap_or(exif);
    let little = tiff.starts_with(b"II");
    let number = |at: usize, long: usize| -> Option<usize> {
        let bytes = tiff.get(at..at + long)?;
        let add = |sum: usize, b: &u8| sum << 8 | usize::from(*b);
        Some(if little { bytes.iter().rev().fold(0, add) } else { bytes.iter().fold(0, add) })
    };
    let found = || {
        let start = number(4, 4)?;
        for i in 0..number(start, 2)? {
            let entry = start + 2 + i * 12;
            if number(entry, 2)? == 0x0112 {
                return number(entry + 8, 2);
            }
        }
        None
    };
    found().filter(|n| (1..=8).contains(n)).unwrap_or(1) as u16
}

/// The pixels turned as `turned` says, and the size they have then.
fn upright(w: usize, h: usize, channels: usize, pixels: Vec<u8>, turned: u16) -> (usize, usize, Vec<u8>) {
    if turned <= 1 {
        return (w, h, pixels);
    }
    let (tw, th) = if turned >= 5 { (h, w) } else { (w, h) };
    let mut out = Vec::with_capacity(pixels.len());
    for y in 0..th {
        for x in 0..tw {
            let (sx, sy) = match turned {
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (y, h - 1 - x),
                7 => (w - 1 - y, h - 1 - x),
                _ => (w - 1 - y, x),
            };
            let at = (sy * w + sx) * channels;
            out.extend_from_slice(&pixels[at..at + channels]);
        }
    }
    (tw, th, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_fits_the_side_asked_for_and_is_never_made_larger() {
        assert_eq!(fitted(4000, 3000, 2000), (2000, 1500));
        assert_eq!(fitted(300, 5000, 1000), (60, 1000));
        assert_eq!(fitted(20, 10, 1000), (20, 10));
        assert_eq!(fitted(9000, 1, 100), (100, 1));
    }

    #[test]
    fn pixels_are_averaged() {
        let mut smaller = Smaller::new((4, 2), (2, 1), 1);
        smaller.take(&[0, 10, 100, 200]);
        smaller.take(&[20, 30, 100, 0]);
        assert_eq!(smaller.out, vec![15, 100]);
    }

    #[test]
    fn a_photograph_taken_upright_is_turned() {
        let exif = b"MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
        assert_eq!(orientation(exif), 6);
        assert_eq!(orientation(b"II"), 1);
        // 1 2 3      4 1
        // 4 5 6  ->  5 2
        //            6 3
        let (w, h, out) = upright(3, 2, 1, vec![1, 2, 3, 4, 5, 6], 6);
        assert_eq!((w, h, out), (2, 3, vec![4, 1, 5, 2, 6, 3]));
        let (_, _, back) = upright(2, 3, 1, vec![4, 1, 5, 2, 6, 3], 8);
        assert_eq!(back, vec![1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn a_png_is_made_smaller_and_written() {
        let folder = std::env::temp_dir().join(format!("saule-shrink-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = |name: &str| folder.join(name).to_str().unwrap().to_string();
        write(&path("a.png"), 64, 32, png::ColorType::Rgb, &vec![90; 64 * 32 * 3]).unwrap();
        shrink(&path("a.png"), "16", &path("b.png")).unwrap();
        let read = png::Decoder::new(BufReader::new(File::open(path("b.png")).unwrap())).read_info().unwrap();
        assert_eq!((read.info().width, read.info().height), (16, 8));
        std::fs::write(path("c.jpg"), "no picture").unwrap();
        assert!(shrink(&path("c.jpg"), "16", &path("d.png")).is_err());
        let _ = std::fs::remove_dir_all(&folder);
    }
}
