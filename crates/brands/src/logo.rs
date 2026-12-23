//! Checks an image and writes it anew from the parts that belong to it. Comments,
//! position data, colour profiles, animation and anything hidden behind the end
//! are left out. Nothing is decoded: what a browser cannot show, it does not show.

/// Bytes, as uploaded.
pub const MAX_BYTES: usize = 200 * 1024;
/// Pixels, each way.
pub const MAX_SIDE: u32 = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogoType {
    Png,
    Jpeg,
    Webp,
}

impl LogoType {
    pub const fn mime(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Webp => "image/webp",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Logo {
    pub kind: LogoType,
    pub width: u32,
    pub height: u32,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LogoError {
    #[error("The logo can have 200 KB at most.")]
    TooManyBytes,
    #[error("Use a PNG, JPEG or WebP file. SVG is not possible.")]
    Unknown,
    #[error("This file is damaged, or animated.")]
    Damaged,
    #[error("The logo can have 1024 by 1024 pixels at most.")]
    TooLarge,
    #[error("The content type does not fit the file.")]
    WrongType,
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

/// Reads from the front and never past the end.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], LogoError> {
        let (head, tail) = self.0.split_at_checked(count).ok_or(LogoError::Damaged)?;
        self.0 = tail;
        Ok(head)
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N], LogoError> {
        self.take(N)?.try_into().map_err(|_| LogoError::Damaged)
    }
    fn byte(&mut self) -> Result<u8, LogoError> {
        Ok(self.array::<1>()?[0])
    }
}

fn size(bytes: u32) -> Result<usize, LogoError> {
    usize::try_from(bytes).map_err(|_| LogoError::Damaged)
}

fn sides(width: u32, height: u32) -> Result<(u32, u32), LogoError> {
    match (width, height) {
        (0, _) | (_, 0) => Err(LogoError::Damaged),
        (1..=MAX_SIDE, 1..=MAX_SIDE) => Ok((width, height)),
        _ => Err(LogoError::TooLarge),
    }
}

impl Logo {
    /// `content_type` is what the client says, which must be true.
    pub fn read(bytes: &[u8], content_type: Option<&str>) -> Result<Self, LogoError> {
        if bytes.len() > MAX_BYTES {
            return Err(LogoError::TooManyBytes);
        }
        let logo = if bytes.starts_with(PNG) {
            png(bytes)?
        } else if bytes.starts_with(&[0xff, 0xd8]) {
            jpeg(bytes)?
        } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
            webp(bytes)?
        } else {
            return Err(LogoError::Unknown);
        };
        if content_type != Some(logo.kind.mime()) {
            return Err(LogoError::WrongType);
        }
        Ok(logo)
    }
}

fn png(bytes: &[u8]) -> Result<Logo, LogoError> {
    let mut reader = Reader(bytes);
    let mut out = reader.take(PNG.len())?.to_vec();
    let mut sizes = None;
    let mut has_data = false;
    loop {
        let start = reader.0;
        let length = size(u32::from_be_bytes(reader.array()?))?;
        let name: [u8; 4] = reader.array()?;
        let data = reader.take(length)?;
        reader.take(4)?; // checksum
        match (&name, sizes) {
            (b"IHDR", None) if length == 13 => {
                let mut header = Reader(data);
                let width = u32::from_be_bytes(header.array()?);
                let height = u32::from_be_bytes(header.array()?);
                sizes = Some(sides(width, height)?);
            }
            (b"IHDR", _) | (_, None) => return Err(LogoError::Damaged),
            (b"IDAT", _) => has_data = true,
            (b"PLTE" | b"tRNS" | b"IEND", _) => {}
            _ => continue,
        }
        out.extend(start.get(..length + 12).ok_or(LogoError::Damaged)?);
        if &name == b"IEND" {
            break;
        }
    }
    let (width, height) = sizes.filter(|_| has_data).ok_or(LogoError::Damaged)?;
    Ok(Logo {
        kind: LogoType::Png,
        width,
        height,
        bytes: out,
    })
}

fn jpeg(bytes: &[u8]) -> Result<Logo, LogoError> {
    let mut reader = Reader(bytes);
    let mut out = reader.take(2)?.to_vec();
    let mut sizes = None;
    let mut has_data = false;
    loop {
        if reader.byte()? != 0xff {
            return Err(LogoError::Damaged);
        }
        let mut marker = reader.byte()?;
        while marker == 0xff {
            marker = reader.byte()?;
        }
        if marker == 0xd9 {
            out.extend([0xff, 0xd9]);
            break;
        }
        let length: [u8; 2] = reader.array()?;
        let data = usize::from(u16::from_be_bytes(length))
            .checked_sub(2)
            .ok_or(LogoError::Damaged)?;
        let data = reader.take(data)?;
        let keep = match marker {
            // Baseline, extended, progressive.
            0xc0..=0xc2 if sizes.is_none() => {
                let mut frame = Reader(data);
                frame.byte()?;
                let height = u16::from_be_bytes(frame.array()?);
                let width = u16::from_be_bytes(frame.array()?);
                sizes = Some(sides(width.into(), height.into())?);
                true
            }
            // Tables and restart interval.
            0xc4 | 0xdb | 0xdd => true,
            // Says how the colours are stored, and nothing else.
            0xee => data.len() == 12 && data.starts_with(b"Adobe"),
            0xda if sizes.is_some() => true,
            // Application data and comments.
            0xe0..=0xef | 0xfe => false,
            _ => return Err(LogoError::Damaged),
        };
        if keep {
            out.extend([0xff, marker]);
            out.extend(length);
            out.extend(data);
        }
        if marker == 0xda {
            has_data = true;
            // Up to the next marker. `ff 00` is a byte of the image, `d0` to `d7`
            // are marks inside it.
            let end = reader
                .0
                .windows(2)
                .position(|pair| pair[0] == 0xff && !matches!(pair[1], 0x00 | 0xd0..=0xd7 | 0xff))
                .ok_or(LogoError::Damaged)?;
            out.extend(reader.take(end)?);
        }
    }
    let (width, height) = sizes.filter(|_| has_data).ok_or(LogoError::Damaged)?;
    Ok(Logo {
        kind: LogoType::Jpeg,
        width,
        height,
        bytes: out,
    })
}

fn chunk(out: &mut Vec<u8>, name: &[u8; 4], data: &[u8]) -> Result<(), LogoError> {
    let length = u32::try_from(data.len()).map_err(|_| LogoError::Damaged)?;
    out.extend(name);
    out.extend(length.to_le_bytes());
    out.extend(data);
    if data.len() % 2 == 1 {
        out.push(0);
    }
    Ok(())
}

fn webp(bytes: &[u8]) -> Result<Logo, LogoError> {
    let mut reader = Reader(bytes);
    reader.take(4)?;
    let length = size(u32::from_le_bytes(reader.array()?))?;
    // Whatever follows is not part of the image.
    let mut reader = Reader(reader.take(length)?);
    reader.take(4)?;
    let (mut image, mut alpha) = (None, None);
    while !reader.0.is_empty() {
        let name: [u8; 4] = reader.array()?;
        let length = size(u32::from_le_bytes(reader.array()?))?;
        let data = reader.take(length)?;
        if length % 2 == 1 && !reader.0.is_empty() {
            reader.byte()?;
        }
        match &name {
            b"VP8 " | b"VP8L" if image.is_none() => image = Some((name, data)),
            b"ALPH" if alpha.is_none() && image.is_none() => alpha = Some(data),
            b"VP8 " | b"VP8L" | b"ALPH" | b"ANIM" | b"ANMF" => return Err(LogoError::Damaged),
            _ => {}
        }
    }
    let (name, data) = image.ok_or(LogoError::Damaged)?;
    let mut header = Reader(data);
    let lossless = &name == b"VP8L";
    let (width, height) = if lossless {
        if header.byte()? != 0x2f {
            return Err(LogoError::Damaged);
        }
        let bits = u32::from_le_bytes(header.array()?);
        sides((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1)?
    } else {
        let frame: [u8; 3] = header.array()?;
        if frame[0] & 1 != 0 || header.array()? != [0x9d, 0x01, 0x2a] {
            return Err(LogoError::Damaged);
        }
        let width = u16::from_le_bytes(header.array()?) & 0x3fff;
        let height = u16::from_le_bytes(header.array()?) & 0x3fff;
        sides(width.into(), height.into())?
    };
    let mut body = b"WEBP".to_vec();
    if let Some(alpha) = alpha.filter(|_| !lossless) {
        // The long form, of which only transparency is used.
        let mut extended = vec![0x10, 0, 0, 0];
        for side in [width, height] {
            extended.extend(&(side - 1).to_le_bytes()[..3]);
        }
        chunk(&mut body, b"VP8X", &extended)?;
        chunk(&mut body, b"ALPH", alpha)?;
    }
    chunk(&mut body, &name, data)?;
    let mut out = Vec::with_capacity(body.len() + 8);
    out.extend(b"RIFF");
    out.extend(
        u32::try_from(body.len())
            .map_err(|_| LogoError::Damaged)?
            .to_le_bytes(),
    );
    out.extend(body);
    Ok(Logo {
        kind: LogoType::Webp,
        width,
        height,
        bytes: out,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLES: [(&[u8], LogoType); 6] = [
        (include_bytes!("../samples/rgba.png"), LogoType::Png),
        (include_bytes!("../samples/palette.png"), LogoType::Png),
        (include_bytes!("../samples/baseline.jpg"), LogoType::Jpeg),
        (include_bytes!("../samples/progressive.jpg"), LogoType::Jpeg),
        (include_bytes!("../samples/lossy.webp"), LogoType::Webp),
        (include_bytes!("../samples/lossless.webp"), LogoType::Webp),
    ];
    const SCRIPT: &[u8] = b"<script>alert(1)</script>";

    fn read(bytes: &[u8]) -> Result<Logo, LogoError> {
        [LogoType::Png, LogoType::Jpeg, LogoType::Webp]
            .into_iter()
            .map(|kind| Logo::read(bytes, Some(kind.mime())))
            .find(|result| *result != Err(LogoError::WrongType))
            .unwrap()
    }

    fn contains(bytes: &[u8], part: &[u8]) -> bool {
        bytes.windows(part.len()).any(|window| window == part)
    }

    #[test]
    fn reads_real_images() {
        for (bytes, kind) in SAMPLES {
            let logo = read(bytes).unwrap();
            assert_eq!((logo.kind, logo.width, logo.height), (kind, 24, 16));
            // Once clean, it stays the same.
            assert_eq!(read(&logo.bytes).unwrap(), logo);
            // The samples carry comments, EXIF or XMP data.
            assert!(!contains(&logo.bytes, SCRIPT), "{kind:?}");
        }
        assert!(SAMPLES.iter().any(|(bytes, _)| contains(bytes, SCRIPT)));
    }

    #[test]
    fn drops_what_follows_the_end() {
        for (bytes, _) in SAMPLES {
            let clean = read(bytes).unwrap();
            let hidden = [bytes, SCRIPT].concat();
            assert_eq!(read(&hidden).unwrap(), clean);
        }
    }

    #[test]
    fn the_content_type_must_be_true() {
        for (bytes, kind) in SAMPLES {
            for said in [
                None,
                Some("image/svg+xml"),
                Some("text/html"),
                Some("image/png"),
                Some("image/jpeg"),
                Some("image/webp"),
            ] {
                assert_eq!(
                    Logo::read(bytes, said).is_ok(),
                    said == Some(kind.mime()),
                    "{said:?}"
                );
            }
        }
    }

    #[test]
    fn refuses_other_files() {
        for bytes in [
            &b""[..],
            b"<svg xmlns='http://www.w3.org/2000/svg' onload='alert(1)'/>",
            b"<?xml version='1.0'?><svg/>",
            b"<html>",
            b"GIF89a",
            b"BM",
            b"%PDF-1.7",
            b"RIFF\x00\x00\x00\x00WAVE",
        ] {
            assert_eq!(
                Logo::read(bytes, Some("image/png")),
                Err(LogoError::Unknown)
            );
        }
        let long = vec![0; MAX_BYTES + 1];
        assert_eq!(read(&long), Err(LogoError::TooManyBytes));
    }

    #[test]
    fn refuses_large_and_empty_images() {
        let png = |width: u32, height: u32| {
            let mut bytes = SAMPLES[0].0.to_vec();
            bytes[16..20].copy_from_slice(&width.to_be_bytes());
            bytes[20..24].copy_from_slice(&height.to_be_bytes());
            read(&bytes)
        };
        assert!(png(1024, 1024).is_ok());
        assert_eq!(png(1025, 10), Err(LogoError::TooLarge));
        assert_eq!(png(10, u32::MAX), Err(LogoError::TooLarge));
        assert_eq!(png(0, 10), Err(LogoError::Damaged));

        let mut jpeg = SAMPLES[2].0.to_vec();
        let frame = jpeg.windows(2).position(|w| w == [0xff, 0xc0]).unwrap();
        jpeg[frame + 5..frame + 7].copy_from_slice(&60_000_u16.to_be_bytes());
        assert_eq!(read(&jpeg), Err(LogoError::TooLarge));

        let mut webp = SAMPLES[4].0.to_vec();
        let start = webp.windows(3).position(|w| w == [0x9d, 1, 0x2a]).unwrap();
        webp[start + 3..start + 5].copy_from_slice(&5000_u16.to_le_bytes());
        assert_eq!(read(&webp), Err(LogoError::TooLarge));
    }

    #[test]
    fn a_file_cut_anywhere_is_an_error_and_never_a_panic() {
        for (bytes, _) in SAMPLES {
            for length in 0..bytes.len() {
                if let Ok(logo) = read(&bytes[..length]) {
                    // Only padding after the last part may be missing.
                    assert_eq!(logo, read(bytes).unwrap());
                }
            }
            // Every byte changed once.
            for at in 0..bytes.len() {
                let mut wrong = bytes.to_vec();
                wrong[at] ^= 0xff;
                let _ = [LogoType::Png, LogoType::Jpeg, LogoType::Webp]
                    .map(|kind| Logo::read(&wrong, Some(kind.mime())));
            }
        }
    }

    #[test]
    fn refuses_animations() {
        let (bytes, _) = SAMPLES[5];
        let mut body = b"WEBP".to_vec();
        chunk(&mut body, b"ANIM", &[0; 6]).unwrap();
        body.extend(&bytes[12..]);
        let mut file = b"RIFF".to_vec();
        file.extend(u32::try_from(body.len()).unwrap().to_le_bytes());
        file.extend(body);
        assert_eq!(read(&file), Err(LogoError::Damaged));
    }
}
