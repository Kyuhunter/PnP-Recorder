//! The timeline: which part of a session is visible, and drawing its waveforms.

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

use crate::capture::from_half;
use crate::flac::BLOCKS_PER_SEC;

pub const LANE_HEIGHT: f32 = 76.0;
pub const COLORS: [(u8, u8, u8); 6] =
    [(88, 101, 242), (224, 128, 58), (47, 158, 120), (194, 82, 155), (59, 143, 196), (165, 138, 31)];

/// Map a linear peak to 0..1 over a 60 dB range.
pub fn loudness(peak: f32) -> f32 {
    (1.0 + peak.max(1e-6).log10() / 3.0).clamp(0.0, 1.0)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub start: f64,
    pub span: f64,
    pub length: f64,
}

impl View {
    pub fn new(length: f64) -> Self {
        let length = length.max(1.0);
        Self { start: 0.0, span: length, length }
    }

    pub fn set(&mut self, start: f64, span: f64) {
        self.span = span.clamp(self.length.min(5.0), self.length);
        self.start = start.clamp(0.0, self.length - self.span);
    }

    pub fn time_at(&self, fraction: f64) -> f64 {
        (self.start + fraction * self.span).clamp(0.0, self.length)
    }

    pub fn fraction_of(&self, time: f64) -> f32 {
        ((time - self.start) / self.span) as f32
    }

    pub fn zoom(&mut self, fraction: f64, steps: f64) {
        let anchor = self.time_at(fraction);
        let span = (self.span * 0.8f64.powf(steps)).clamp(self.length.min(5.0), self.length);
        self.set(anchor - fraction * span, span);
    }

    /// Times to label, spaced for a view `width` logical pixels wide.
    pub fn ticks(&self, width: f32) -> impl Iterator<Item = f64> + use<> {
        let per_second = f64::from(width) / self.span;
        let step = [1, 2, 5, 10, 30, 60, 120, 300, 600, 1200, 1800, 3600].into_iter()
            .map(f64::from).find(|s| s * per_second >= 80.0).unwrap_or(7200.0);
        let end = self.start + self.span;
        let first = (self.start / step).ceil() as u64;
        (first..).map(move |n| n as f64 * step).take_while(move |t| *t <= end)
    }

    /// The loudest peak under each of `width` pixel columns.
    pub fn columns(&self, peaks: &[u16], width: usize) -> Vec<f32> {
        let edge = |x: usize| {
            (self.start + x as f64 / width as f64 * self.span) * BLOCKS_PER_SEC as f64
        };
        (0..width).map(|x| {
            let first = (edge(x) as usize).min(peaks.len());
            let last = (edge(x + 1).ceil() as usize).max(first + 1).min(peaks.len());
            from_half(peaks[first..last].iter().copied().max().unwrap_or(0))
        }).collect()
    }

    pub fn draw(&self, peaks: &[u16], width: u32, height: u32, color: usize, muted: bool) -> Image {
        let (r, g, b) = COLORS[color % COLORS.len()];
        let ink = Rgba8Pixel::new(r, g, b, if muted { 70 } else { 255 });
        let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
        let columns = self.columns(peaks, width as usize);
        let half = height as f32 / 2.0;
        for (y, row) in buffer.make_mut_slice().chunks_mut(width as usize).enumerate() {
            let distance = (y as f32 + 0.5 - half).abs();
            for (pixel, peak) in row.iter_mut().zip(&columns) {
                if distance <= (loudness(*peak) * half * 0.9).max(1.0) {
                    *pixel = ink;
                }
            }
        }
        Image::from_rgba8(buffer)
    }
}
