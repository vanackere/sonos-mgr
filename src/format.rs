use crate::Generation;

/// What a player accepts for one file format.
///
/// Check a file before sending it. A player accepts `Play` for a 96 kHz file,
/// then reports `STOPPED` with status `OK` and stays silent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// The highest sample rate, in hertz.
    pub rate: u32,
    /// The highest number of channels.
    pub channels: u16,
    /// The highest bit depth.
    pub bits: u16,
}

/// The limit a file exceeds, with the highest value accepted. Resample,
/// reduce the bit depth or mix down before sending it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Excess {
    /// The sample rate is too high.
    Rate(u32),
    /// There are too many channels.
    Channels(u16),
    /// The bit depth is too high.
    Bits(u16),
}

impl Limits {
    /// The limits of a player running `generation` for files with this
    /// extension, without its dot. `None` if Sonos is not known to play the
    /// format. S2 plays 24 bits, except in WAV and AIFF.
    pub fn new(generation: Generation, extension: &str) -> Option<Self> {
        let pcm = matches!(mime_type(extension)?, "audio/wav" | "audio/aiff");
        let deep = generation == Generation::S2 && !pcm;
        Some(Self {
            rate: 48_000,
            channels: 2,
            bits: if deep { 24 } else { 16 },
        })
    }

    /// The first limit exceeded, or `None` if all three are met. Pass `None`
    /// for `bits` for lossy formats.
    pub fn exceeded_by(&self, rate: u32, channels: u16, bits: Option<u16>) -> Option<Excess> {
        if channels > self.channels {
            Some(Excess::Channels(self.channels))
        } else if rate > self.rate {
            Some(Excess::Rate(self.rate))
        } else if bits.is_some_and(|b| b > self.bits) {
            Some(Excess::Bits(self.bits))
        } else {
            None
        }
    }
}

/// The MIME type to announce for files with this extension, without its dot.
/// `None` if Sonos is not known to play the format.
pub fn mime_type(extension: &str) -> Option<&'static str> {
    Some(match extension.to_ascii_lowercase().as_str() {
        "flac" => "audio/flac",
        "mp3" => "audio/mpeg",
        // AAC or ALAC.
        "m4a" | "m4b" | "mp4" => "audio/mp4",
        "aac" => "audio/aac",
        "ogg" | "oga" => "application/ogg",
        "wma" | "asf" => "audio/x-ms-wma",
        "wav" => "audio/wav",
        "aif" | "aiff" | "aifc" => "audio/aiff",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_held_to_its_formats_limits() {
        let flac = Limits::new(Generation::S2, "flac").unwrap();
        assert_eq!(flac.exceeded_by(44_100, 2, Some(24)), None);
        assert_eq!(
            flac.exceeded_by(96_000, 2, Some(24)),
            Some(Excess::Rate(48_000))
        );
        assert_eq!(
            flac.exceeded_by(48_000, 6, Some(16)),
            Some(Excess::Channels(2))
        );
        for (generation, extension) in [(Generation::S1, "flac"), (Generation::S2, "WAV")] {
            assert_eq!(
                Limits::new(generation, extension)
                    .unwrap()
                    .exceeded_by(44_100, 2, Some(24)),
                Some(Excess::Bits(16))
            );
        }
        assert_eq!(
            Limits::new(Generation::S2, "mp3")
                .unwrap()
                .exceeded_by(48_000, 2, None),
            None
        );
    }

    #[test]
    fn a_format_sonos_does_not_play_has_no_limits() {
        for extension in ["opus", "dsf", "ape", ""] {
            assert_eq!(mime_type(extension), None);
            assert_eq!(Limits::new(Generation::S1, extension), None);
        }
        assert_eq!(mime_type("M4A"), Some("audio/mp4"));
    }
}
