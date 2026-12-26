//! WAV export (SPEC: 32-bit float, interleaved stereo, host sample rate).

use std::path::Path;

use hound::{SampleFormat, WavSpec, WavWriter};

use crate::ring::{RingBuffer, Selection};

#[derive(Debug)]
pub enum WavExportError {
    EmptySelection,
    OutOfRange,
    Io(std::io::Error),
    Hound(hound::Error),
}

impl From<std::io::Error> for WavExportError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<hound::Error> for WavExportError {
    fn from(value: hound::Error) -> Self {
        Self::Hound(value)
    }
}

impl std::fmt::Display for WavExportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptySelection => write!(f, "empty selection"),
            Self::OutOfRange => write!(f, "selection out of range"),
            Self::Io(e) => write!(f, "io error: {e}"),
            Self::Hound(e) => write!(f, "wav error: {e}"),
        }
    }
}

impl std::error::Error for WavExportError {}

/// Amplitude at or below which a stereo frame counts as silence (-60 dBFS).
pub const SILENCE_THRESHOLD: f32 = 0.001;

/// Trim leading and trailing silent frames from interleaved stereo samples.
///
/// Only the start and the end are trimmed: silence between the first and last audible frame is
/// kept. A frame is silent when both channels are at or below [`SILENCE_THRESHOLD`] in magnitude.
/// Returns the input unchanged when every frame is silent, so a silent clip never becomes empty.
pub fn trim_silence(samples: &[f32]) -> &[f32] {
    let frames = samples.len() / 2;
    let audible = |frame: usize| {
        samples[frame * 2].abs() > SILENCE_THRESHOLD
            || samples[frame * 2 + 1].abs() > SILENCE_THRESHOLD
    };
    let Some(first) = (0..frames).find(|&frame| audible(frame)) else {
        return samples;
    };
    let last = (first..frames)
        .rev()
        .find(|&frame| audible(frame))
        .unwrap_or(first);
    &samples[first * 2..(last + 1) * 2]
}

/// Write a logical selection from `buffer` to `path` as 32-bit float stereo WAV.
pub fn write_selection_wav(
    buffer: &RingBuffer,
    selection: Selection,
    path: impl AsRef<Path>,
) -> Result<(), WavExportError> {
    let samples = copy_selection(buffer, selection)?;
    write_interleaved_wav(&samples, buffer.sample_rate(), path)
}

/// Copy a logical selection into interleaved stereo samples, ready for [`write_interleaved_wav`].
///
/// Callers sharing the ring with the audio thread copy under the lock and write the file after
/// releasing it, so disk I/O never blocks `process()`.
pub fn copy_selection(
    buffer: &RingBuffer,
    selection: Selection,
) -> Result<Vec<f32>, WavExportError> {
    if selection.is_empty() {
        return Err(WavExportError::EmptySelection);
    }
    buffer
        .copy_selection_interleaved(selection)
        .ok_or(WavExportError::OutOfRange)
}

/// Write interleaved stereo samples to `path` as 32-bit float WAV at `sample_rate`.
pub fn write_interleaved_wav(
    samples: &[f32],
    sample_rate: f32,
    path: impl AsRef<Path>,
) -> Result<(), WavExportError> {
    let spec = WavSpec {
        channels: 2,
        sample_rate: sample_rate.round().max(1.0) as u32,
        bits_per_sample: 32,
        sample_format: SampleFormat::Float,
    };

    let mut writer = WavWriter::create(path.as_ref(), spec)?;
    for &s in samples {
        writer.write_sample(s)?;
    }
    writer.finalize()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ring::RingBuffer;

    #[test]
    fn writes_32bit_float_stereo_at_buffer_sample_rate() {
        let mut rb = RingBuffer::with_capacity(48_000.0, 16);
        for i in 0..8 {
            rb.write_frame(i as f32 * 0.1, -(i as f32 * 0.1));
        }

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sel.wav");
        let sel = Selection::new(2, 6).unwrap();
        write_selection_wav(&rb, sel, &path).unwrap();

        let mut reader = hound::WavReader::open(&path).unwrap();
        let spec = reader.spec();
        assert_eq!(spec.channels, 2);
        assert_eq!(spec.sample_rate, 48_000);
        assert_eq!(spec.bits_per_sample, 32);
        assert_eq!(spec.sample_format, SampleFormat::Float);

        let data: Vec<f32> = reader.samples::<f32>().map(|s| s.unwrap()).collect();
        assert_eq!(data.len(), 4 * 2);
        assert!((data[0] - 0.2).abs() < 1e-6);
        assert!((data[1] - (-0.2)).abs() < 1e-6);
    }

    #[test]
    fn trim_silence_cuts_only_the_edges_and_keeps_middle_silence() {
        let samples = [
            0.0,
            0.0,
            0.0005,
            -0.0005,
            0.5,
            0.25,
            0.0,
            0.0,
            0.0,
            0.75,
            0.0,
            SILENCE_THRESHOLD,
            0.0,
            0.0,
        ];
        assert_eq!(
            trim_silence(&samples),
            &[0.5, 0.25, 0.0, 0.0, 0.0, 0.75],
            "silence between audible frames must stay"
        );
    }

    #[test]
    fn trim_silence_keeps_fully_audible_and_all_silent_inputs() {
        let audible = [0.1, -0.1, 0.2, -0.2];
        assert_eq!(trim_silence(&audible), audible);

        let silent = [0.0, 0.0, 0.0002, -0.0002];
        assert_eq!(
            trim_silence(&silent),
            silent,
            "a silent clip stays non-empty"
        );
        assert_eq!(trim_silence(&[]), &[] as &[f32]);
    }
}
