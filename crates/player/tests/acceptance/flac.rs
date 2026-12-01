//! Writing FLAC files for the tests that play them with the bundled FLAC
//! decoder: 16-bit audio stored as it is, with tags and a picture.
//!
//! Only what those files need of the format is here. The decoder's own
//! tests, in the plugins' repository, cover the format.

/// Samples in a frame.
const BLOCK: usize = 4096;

fn crc8(bytes: &[u8]) -> u8 {
    let mut crc = 0u8;
    for &byte in bytes {
        crc ^= byte;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 {
                (crc << 1) ^ 0x07
            } else {
                crc << 1
            };
        }
    }
    crc
}

fn crc16(bytes: &[u8]) -> u16 {
    let mut crc = 0u16;
    for &byte in bytes {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x8005
            } else {
                crc << 1
            };
        }
    }
    crc
}

/// A frame number, coded like UTF-8.
fn coded(number: u32) -> Vec<u8> {
    match number {
        0..0x80 => vec![number as u8],
        0x80..0x800 => vec![0xc0 | (number >> 6) as u8, 0x80 | (number & 0x3f) as u8],
        _ => vec![
            0xe0 | (number >> 12) as u8,
            0x80 | ((number >> 6) & 0x3f) as u8,
            0x80 | (number & 0x3f) as u8,
        ],
    }
}

fn metadata_block(last: bool, kind: u8, body: &[u8]) -> Vec<u8> {
    let mut block = vec![kind | if last { 0x80 } else { 0 }];
    block.extend(&(body.len() as u32).to_be_bytes()[1..]);
    block.extend(body);
    block
}

/// A FLAC file of 16-bit audio at `rate`, holding `samples` (interleaved,
/// for `channels` channels), these tags as Vorbis comments (`FIELD=value`),
/// and `cover` as its front cover when given, as a PNG.
pub fn file(
    rate: u32,
    channels: usize,
    samples: &[i32],
    tags: &[&str],
    cover: Option<&[u8]>,
) -> Vec<u8> {
    let frames = samples.len() / channels;

    // The stream information: block sizes, no frame sizes, then the rate,
    // channel count, bit depth and length packed into eight bytes.
    let mut info = Vec::new();
    info.extend((BLOCK as u16).to_be_bytes());
    info.extend((BLOCK as u16).to_be_bytes());
    info.extend([0; 6]);
    let packed =
        (u64::from(rate) << 44) | ((channels as u64 - 1) << 41) | (15 << 36) | frames as u64;
    info.extend(packed.to_be_bytes());
    info.extend([0; 16]);

    let mut comments = Vec::new();
    let vendor = b"softaux player tests";
    comments.extend((vendor.len() as u32).to_le_bytes());
    comments.extend(vendor);
    comments.extend((tags.len() as u32).to_le_bytes());
    for tag in tags {
        comments.extend((tag.len() as u32).to_le_bytes());
        comments.extend(tag.as_bytes());
    }

    let mut file = b"fLaC".to_vec();
    file.extend(metadata_block(false, 0, &info));
    file.extend(metadata_block(cover.is_none(), 4, &comments));
    if let Some(cover) = cover {
        let mut picture = Vec::new();
        // The type (3: front cover), the media type, no description, and
        // the picture's dimensions left unstated.
        picture.extend(3u32.to_be_bytes());
        picture.extend(9u32.to_be_bytes());
        picture.extend(b"image/png");
        picture.extend([0; 20]);
        picture.extend((cover.len() as u32).to_be_bytes());
        picture.extend(cover);
        file.extend(metadata_block(true, 6, &picture));
    }

    for (number, block) in samples.chunks(BLOCK * channels).enumerate() {
        let size = block.len() / channels;
        // The header: the block size in sixteen bits at its end, the rate
        // and bit depth left to the stream information.
        let mut frame = vec![0xff, 0xf8, 0x70, (channels as u8 - 1) << 4];
        frame.extend(coded(number as u32));
        frame.extend((size as u16 - 1).to_be_bytes());
        frame.push(crc8(&frame));
        for channel in 0..channels {
            // A subframe stored as it is.
            frame.push(0x02);
            for sample in block.iter().skip(channel).step_by(channels) {
                frame.extend((*sample as i16).to_be_bytes());
            }
        }
        frame.extend(crc16(&frame).to_be_bytes());
        file.extend(frame);
    }
    file
}

/// A PNG picture of `width` by `height` pixels, all of one grey.
pub fn png(width: u32, height: u32) -> Vec<u8> {
    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = u32::MAX;
        for &byte in bytes {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xedb8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }
    fn chunk(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut chunk = (body.len() as u32).to_be_bytes().to_vec();
        chunk.extend(kind);
        chunk.extend(body);
        chunk.extend(crc32(&chunk[4..]).to_be_bytes());
        chunk
    }

    // Eight-bit grey: each row is a filter byte and a byte a pixel.
    let row_length = 1 + width as usize;
    let pixels = vec![0x80u8; row_length * height as usize]
        .chunks(row_length)
        .flat_map(|row| {
            let mut row = row.to_vec();
            row[0] = 0;
            row
        })
        .collect::<Vec<u8>>();
    // The pixels in one stored block of a zlib stream, with its checksum.
    let (mut low, mut high) = (1u32, 0u32);
    for &byte in &pixels {
        low = (low + u32::from(byte)) % 65_521;
        high = (high + low) % 65_521;
    }
    let mut data = vec![0x78, 0x01, 0x01];
    data.extend((pixels.len() as u16).to_le_bytes());
    data.extend((!(pixels.len() as u16)).to_le_bytes());
    data.extend(&pixels);
    data.extend(((high << 16) | low).to_be_bytes());

    let mut header = Vec::new();
    header.extend(width.to_be_bytes());
    header.extend(height.to_be_bytes());
    header.extend([8, 0, 0, 0, 0]);
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.extend(chunk(b"IHDR", &header));
    png.extend(chunk(b"IDAT", &data));
    png.extend(chunk(b"IEND", &[]));
    png
}
