//! SXPCM: uncompressed audio in a container made up for the tests.
//!
//! ```text
//! magic            8 bytes  "SXPCM1\n\0"
//! sample rate      u32
//! channels         u16
//! bits per sample  u16      16 or 24
//! frames           u64
//! tag count        u32
//!   per tag:  key length u16, key, value length u32, value   (UTF-8)
//! picture:    media type length u16, media type, data length u32, data
//!             (a data length of 0 means there is no picture)
//! samples          interleaved, signed, little-endian
//! ```
//!
//! All integers are little-endian.

pub const MAGIC: &[u8; 8] = b"SXPCM1\n\0";
pub const EXTENSION: &str = "sxpcm";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub media_type: String,
    pub data: Vec<u8>,
}

/// Everything in an SXPCM file except the samples.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
    pub frames: u64,
    pub tags: Vec<(String, String)>,
    pub picture: Option<Picture>,
}

impl Header {
    pub fn bytes_per_frame(&self) -> u64 {
        u64::from(self.channels) * u64::from(self.bits_per_sample / 8)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    /// The bytes do not start with the SXPCM magic.
    NotSxpcm,
    /// The header continues beyond the bytes given.
    Truncated,
    /// The header is complete but does not describe a valid file.
    Invalid(&'static str),
}

struct Reader<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, length: usize) -> Result<&'a [u8], ParseError> {
        let end = self
            .position
            .checked_add(length)
            .ok_or(ParseError::Truncated)?;
        let slice = self
            .bytes
            .get(self.position..end)
            .ok_or(ParseError::Truncated)?;
        self.position = end;
        Ok(slice)
    }

    fn u16(&mut self) -> Result<u16, ParseError> {
        Ok(u16::from_le_bytes(
            self.take(2)?.try_into().expect("two bytes"),
        ))
    }

    fn u32(&mut self) -> Result<u32, ParseError> {
        Ok(u32::from_le_bytes(
            self.take(4)?.try_into().expect("four bytes"),
        ))
    }

    fn u64(&mut self) -> Result<u64, ParseError> {
        Ok(u64::from_le_bytes(
            self.take(8)?.try_into().expect("eight bytes"),
        ))
    }

    fn text(&mut self, length: usize) -> Result<String, ParseError> {
        String::from_utf8(self.take(length)?.to_vec())
            .map_err(|_| ParseError::Invalid("text is not UTF-8"))
    }
}

/// Parses the header at the start of `bytes`. Returns it with the offset at
/// which the samples begin.
pub fn parse_header(bytes: &[u8]) -> Result<(Header, u64), ParseError> {
    if bytes.len() < MAGIC.len() {
        return if MAGIC.starts_with(bytes) {
            Err(ParseError::Truncated)
        } else {
            Err(ParseError::NotSxpcm)
        };
    }
    if &bytes[..MAGIC.len()] != MAGIC {
        return Err(ParseError::NotSxpcm);
    }

    let mut reader = Reader {
        bytes,
        position: MAGIC.len(),
    };
    let sample_rate = reader.u32()?;
    let channels = reader.u16()?;
    let bits_per_sample = reader.u16()?;
    let frames = reader.u64()?;

    let tag_count = reader.u32()?;
    let mut tags = Vec::new();
    for _ in 0..tag_count {
        let key_length = usize::from(reader.u16()?);
        let key = reader.text(key_length)?;
        let value_length = reader.u32()? as usize;
        let value = reader.text(value_length)?;
        tags.push((key, value));
    }

    let media_type_length = usize::from(reader.u16()?);
    let media_type = reader.text(media_type_length)?;
    let picture_length = reader.u32()? as usize;
    let picture_data = reader.take(picture_length)?;
    let picture = (picture_length > 0).then(|| Picture {
        media_type,
        data: picture_data.to_vec(),
    });

    if sample_rate == 0 {
        return Err(ParseError::Invalid("sample rate is zero"));
    }
    if channels == 0 {
        return Err(ParseError::Invalid("no channels"));
    }
    if bits_per_sample != 16 && bits_per_sample != 24 {
        return Err(ParseError::Invalid("bits per sample must be 16 or 24"));
    }

    let header = Header {
        sample_rate,
        channels,
        bits_per_sample,
        frames,
        tags,
        picture,
    };
    Ok((header, reader.position as u64))
}

/// Writes a complete file. `samples` holds `header.frames` frames, interleaved,
/// each sample within the range of `header.bits_per_sample`.
pub fn write_file(header: &Header, samples: &[i32]) -> Vec<u8> {
    assert_eq!(
        samples.len() as u64,
        header.frames * u64::from(header.channels),
        "one sample per channel per frame"
    );

    let mut file = Vec::new();
    file.extend_from_slice(MAGIC);
    file.extend_from_slice(&header.sample_rate.to_le_bytes());
    file.extend_from_slice(&header.channels.to_le_bytes());
    file.extend_from_slice(&header.bits_per_sample.to_le_bytes());
    file.extend_from_slice(&header.frames.to_le_bytes());

    file.extend_from_slice(&(header.tags.len() as u32).to_le_bytes());
    for (key, value) in &header.tags {
        file.extend_from_slice(&(key.len() as u16).to_le_bytes());
        file.extend_from_slice(key.as_bytes());
        file.extend_from_slice(&(value.len() as u32).to_le_bytes());
        file.extend_from_slice(value.as_bytes());
    }

    let (media_type, data): (&str, &[u8]) = match &header.picture {
        Some(picture) => (&picture.media_type, &picture.data),
        None => ("", &[]),
    };
    file.extend_from_slice(&(media_type.len() as u16).to_le_bytes());
    file.extend_from_slice(media_type.as_bytes());
    file.extend_from_slice(&(data.len() as u32).to_le_bytes());
    file.extend_from_slice(data);

    let bytes_per_sample = usize::from(header.bits_per_sample / 8);
    for sample in samples {
        file.extend_from_slice(&sample.to_le_bytes()[..bytes_per_sample]);
    }
    file
}

/// Converts one stored sample to the float the decoder must produce. The
/// conversion is exact: the result times `2^(bits - 1)` is the integer again.
pub fn sample_to_f32(sample: i32, bits_per_sample: u16) -> f32 {
    sample as f32 / (1u32 << (bits_per_sample - 1)) as f32
}

/// Reads the sample that starts at `bytes[0]`, sign-extended.
pub fn read_sample(bytes: &[u8], bits_per_sample: u16) -> i32 {
    match bits_per_sample {
        16 => i32::from(i16::from_le_bytes([bytes[0], bytes[1]])),
        _ => i32::from_le_bytes([0, bytes[0], bytes[1], bytes[2]]) >> 8,
    }
}

/// Converts interleaved stored samples into the layout decoders return:
/// all frames of channel 0, then all frames of channel 1, and so on.
pub fn deinterleave_to_f32(bytes: &[u8], channels: u16, bits_per_sample: u16) -> Vec<f32> {
    let channels = usize::from(channels);
    let bytes_per_sample = usize::from(bits_per_sample / 8);
    let frames = bytes.len() / (bytes_per_sample * channels);
    let mut planar = vec![0.0; frames * channels];
    for frame in 0..frames {
        for channel in 0..channels {
            let start = (frame * channels + channel) * bytes_per_sample;
            planar[channel * frames + frame] = sample_to_f32(
                read_sample(&bytes[start..], bits_per_sample),
                bits_per_sample,
            );
        }
    }
    planar
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stereo_16_bit() -> Header {
        Header {
            sample_rate: 44_100,
            channels: 2,
            bits_per_sample: 16,
            frames: 3,
            tags: vec![("title".into(), "Blue".into())],
            picture: Some(Picture {
                media_type: "image/png".into(),
                data: vec![1, 2, 3],
            }),
        }
    }

    // nornheim: SOFT-5/AC1
    #[test]
    fn header_written_by_write_file_parses_to_the_same_header() {
        let file = write_file(&stereo_16_bit(), &[1, -1, 2, -2, 3, -3]);

        let (header, _) = parse_header(&file).unwrap();

        assert_eq!(header, stereo_16_bit());
    }

    // nornheim: SOFT-5/AC1
    #[test]
    fn parsed_data_offset_points_at_the_first_sample() {
        let file = write_file(&stereo_16_bit(), &[0x1234, 0, 0, 0, 0, 0]);

        let (_, offset) = parse_header(&file).unwrap();

        assert_eq!(file[offset as usize..][..2], [0x34, 0x12]);
    }

    // nornheim: SOFT-5/AC1
    #[test]
    fn header_cut_short_is_reported_as_truncated() {
        let file = write_file(&stereo_16_bit(), &[0; 6]);

        assert_eq!(parse_header(&file[..20]), Err(ParseError::Truncated));
    }

    // nornheim: SOFT-5/AC1
    #[test]
    fn bytes_with_another_magic_are_reported_as_not_sxpcm() {
        assert_eq!(parse_header(b"RIFF....WAVEfmt "), Err(ParseError::NotSxpcm));
    }

    // nornheim: SOFT-5/AC1
    #[test]
    fn eight_bit_header_is_rejected_naming_the_bit_depth() {
        let mut header = stereo_16_bit();
        header.bits_per_sample = 8;
        let file = write_file(&header, &[0; 6]);

        assert_eq!(
            parse_header(&file),
            Err(ParseError::Invalid("bits per sample must be 16 or 24"))
        );
    }

    // nornheim: SOFT-5/AC1
    #[test]
    fn full_scale_negative_16_bit_sample_converts_to_minus_one() {
        assert_eq!(sample_to_f32(-32_768, 16), -1.0);
    }

    // nornheim: SOFT-5/AC1
    #[test]
    fn negative_24_bit_sample_is_read_sign_extended() {
        assert_eq!(read_sample(&[0xFF, 0xFF, 0xFF], 24), -1);
    }

    // nornheim: SOFT-5/AC1
    #[test]
    fn interleaved_stereo_is_deinterleaved_channel_after_channel() {
        let mut bytes = Vec::new();
        for sample in [16_384i16, -16_384, 8_192, -8_192] {
            bytes.extend_from_slice(&sample.to_le_bytes());
        }

        assert_eq!(deinterleave_to_f32(&bytes, 2, 16), [0.5, 0.25, -0.5, -0.25]);
    }
}
