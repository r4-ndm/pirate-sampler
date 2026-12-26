//! Audio clip import: decode a WAV file into interleaved stereo frames at a target sample rate.

use std::path::Path;

use hound::{SampleFormat, WavReader};

#[derive(Debug)]
pub enum ClipDecodeError {
    Io(std::io::Error),
    Wav(hound::Error),
    Empty,
    Unsupported(&'static str),
}

impl From<std::io::Error> for ClipDecodeError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<hound::Error> for ClipDecodeError {
    fn from(value: hound::Error) -> Self {
        Self::Wav(value)
    }
}

impl std::fmt::Display for ClipDecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "io error: {error}"),
            Self::Wav(error) => write!(f, "unsupported or invalid WAV file ({error})"),
            Self::Empty => write!(f, "the file contains no audio"),
            Self::Unsupported(what) => write!(f, "unsupported audio layout: {what}"),
        }
    }
}

impl std::error::Error for ClipDecodeError {}

/// A decoded audio clip, ready to write into a [`crate::RingBuffer`].
#[derive(Debug, Clone, PartialEq)]
pub struct DecodedClip {
    /// Interleaved stereo samples at the target sample rate.
    pub samples: Vec<f32>,
    /// Sample rate of the file as stored on disk.
    pub source_sample_rate: u32,
    /// Channel count of the file as stored on disk.
    pub source_channels: u16,
}

impl DecodedClip {
    pub fn frames(&self) -> usize {
        self.samples.len() / 2
    }
}

/// Decode the WAV file at `path` into interleaved stereo samples at `target_rate`.
///
/// Mono files are duplicated to both channels. Files with more than two channels keep the first
/// two. A file at another sample rate is resampled linearly. Only uncompressed WAV is supported.
pub fn decode_clip_file(
    path: impl AsRef<Path>,
    target_rate: f32,
) -> Result<DecodedClip, ClipDecodeError> {
    let mut reader = WavReader::open(path)?;
    let spec = reader.spec();
    if spec.sample_rate == 0 {
        return Err(ClipDecodeError::Unsupported("zero sample rate"));
    }
    if spec.channels == 0 {
        return Err(ClipDecodeError::Unsupported("zero channels"));
    }

    let raw: Vec<f32> = match spec.sample_format {
        SampleFormat::Float => {
            if spec.bits_per_sample != 32 {
                return Err(ClipDecodeError::Unsupported("float WAV must be 32-bit"));
            }
            reader.samples::<f32>().collect::<Result<_, _>>()?
        }
        SampleFormat::Int => {
            if spec.bits_per_sample == 0 || spec.bits_per_sample > 32 {
                return Err(ClipDecodeError::Unsupported("integer WAV must be 8-32 bit"));
            }
            let scale = 1.0 / ((1u64 << (spec.bits_per_sample - 1)) as f32);
            reader
                .samples::<i32>()
                .map(|sample| sample.map(|value| value as f32 * scale))
                .collect::<Result<_, _>>()?
        }
    };

    let channels = usize::from(spec.channels);
    let frames = raw.len() / channels;
    if frames == 0 {
        return Err(ClipDecodeError::Empty);
    }

    let mut stereo = Vec::with_capacity(frames * 2);
    for frame in 0..frames {
        let base = frame * channels;
        let left = sanitize(raw[base]);
        let right = if channels >= 2 {
            sanitize(raw[base + 1])
        } else {
            left
        };
        stereo.push(left);
        stereo.push(right);
    }

    let source_rate = f64::from(spec.sample_rate);
    if target_rate.is_finite()
        && target_rate > 1.0
        && (f64::from(spec.sample_rate) - f64::from(target_rate)).abs() >= 0.5
    {
        stereo = resample_linear(&stereo, source_rate, f64::from(target_rate));
    }

    Ok(DecodedClip {
        samples: stereo,
        source_sample_rate: spec.sample_rate,
        source_channels: spec.channels,
    })
}

#[inline]
fn sanitize(value: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        0.0
    }
}

/// Linear-interpolation resampler for interleaved stereo samples.
fn resample_linear(samples: &[f32], source_rate: f64, target_rate: f64) -> Vec<f32> {
    let in_frames = samples.len() / 2;
    if in_frames == 0 || source_rate <= 0.0 || target_rate <= 0.0 {
        return samples.to_vec();
    }
    let out_frames = ((in_frames as f64 * target_rate / source_rate).round() as usize).max(1);
    let step = source_rate / target_rate;
    let mut out = Vec::with_capacity(out_frames * 2);
    for i in 0..out_frames {
        let pos = i as f64 * step;
        let first = (pos.floor() as usize).min(in_frames - 1);
        let second = (first + 1).min(in_frames - 1);
        let frac = (pos - first as f64) as f32;
        for channel in 0..2 {
            let a = samples[first * 2 + channel];
            let b = samples[second * 2 + channel];
            out.push(a + (b - a) * frac);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use hound::{WavSpec, WavWriter};

    fn write_wav(path: &Path, spec: WavSpec, samples: &[f32]) {
        let mut writer = WavWriter::create(path, spec).unwrap();
        match spec.sample_format {
            SampleFormat::Float => {
                for &sample in samples {
                    writer.write_sample(sample).unwrap();
                }
            }
            SampleFormat::Int => {
                let bits = spec.bits_per_sample;
                let max = (1i64 << (bits - 1)) as f32;
                for &sample in samples {
                    let value = (sample * max).round().clamp(-max, max - 1.0) as i32;
                    writer.write_sample(value).unwrap();
                }
            }
        }
        writer.finalize().unwrap();
    }

    #[test]
    fn decodes_stereo_float_wav_at_the_same_rate() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clip.wav");
        let spec = WavSpec {
            channels: 2,
            sample_rate: 48_000,
            bits_per_sample: 32,
            sample_format: SampleFormat::Float,
        };
        write_wav(&path, spec, &[0.0, 0.0, 0.5, -0.5, 1.0, -1.0]);

        let clip = decode_clip_file(&path, 48_000.0).unwrap();
        assert_eq!(clip.frames(), 3);
        assert_eq!(clip.source_sample_rate, 48_000);
        assert_eq!(clip.source_channels, 2);
        assert_eq!(clip.samples, vec![0.0, 0.0, 0.5, -0.5, 1.0, -1.0]);
    }

    #[test]
    fn decodes_mono_int_wav_and_duplicates_to_both_channels() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mono.wav");
        let spec = WavSpec {
            channels: 1,
            sample_rate: 44_100,
            bits_per_sample: 16,
            sample_format: SampleFormat::Int,
        };
        write_wav(&path, spec, &[0.5, -1.0, 0.0]);

        let clip = decode_clip_file(&path, 44_100.0).unwrap();
        assert_eq!(clip.frames(), 3);
        assert_eq!(clip.samples, vec![0.5, 0.5, -1.0, -1.0, 0.0, 0.0]);
    }

    #[test]
    fn resamples_to_the_target_rate_with_linear_interpolation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("short.wav");
        let spec = WavSpec {
            channels: 2,
            sample_rate: 2,
            bits_per_sample: 32,
            sample_format: SampleFormat::Float,
        };
        // Two frames at 2 Hz (one second): L ramps 0->1, R ramps 0->-1.
        write_wav(&path, spec, &[0.0, 0.0, 1.0, -1.0]);

        let clip = decode_clip_file(&path, 4.0).unwrap();
        assert_eq!(clip.frames(), 4);
        assert_eq!(clip.source_sample_rate, 2);
        assert!((clip.samples[0] - 0.0).abs() < 1e-6);
        assert!((clip.samples[1] - 0.0).abs() < 1e-6);
        assert!((clip.samples[2] - 0.5).abs() < 1e-6);
        assert!((clip.samples[3] + 0.5).abs() < 1e-6);
        assert!((clip.samples[4] - 1.0).abs() < 1e-6);
        assert!((clip.samples[5] + 1.0).abs() < 1e-6);
    }

    #[test]
    fn rejects_files_that_are_not_wav() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("junk.wav");
        std::fs::write(&path, b"definitely not a wav file").unwrap();
        assert!(matches!(
            decode_clip_file(&path, 48_000.0),
            Err(ClipDecodeError::Wav(_))
        ));
    }
}
