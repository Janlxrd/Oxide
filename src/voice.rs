use std::f32::consts::TAU;

pub const RATE: usize = 16_000;
pub const CHUNK: usize = 512;
const PAST: usize = 64;
const SIZE: usize = 256;
const BINS: usize = SIZE / 2 + 1;
const FRAMES: usize = 4;
const HIDDEN: usize = 128;

pub struct Voice {
    parts: Vec<Vec<f32>>,
    waves: Vec<(Vec<f32>, Vec<f32>)>,
    past: [f32; PAST],
    hidden: Vec<f32>,
    cell: Vec<f32>,
}

fn half(h: u16) -> f32 {
    let (sign, exp, low) = (if h & 0x8000 != 0 { -1.0 } else { 1.0 }, (h >> 10 & 31) as i32, (h & 1023) as f32);
    sign * if exp == 0 { low * 2f32.powi(-24) } else { (1.0 + low / 1024.0) * 2f32.powi(exp - 15) }
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut sums = [0f32; 8];
    let (x, y) = (a.chunks_exact(8), b.chunks_exact(8));
    let rest: f32 = x.remainder().iter().zip(y.remainder()).map(|(a, b)| a * b).sum();
    for (a, b) in x.zip(y) {
        for i in 0..8 {
            sums[i] += a[i] * b[i];
        }
    }
    sums.iter().sum::<f32>() + rest
}

fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

fn conv(input: &[f32], length: usize, weight: &[f32], bias: &[f32], stride: usize) -> Vec<f32> {
    let (channels, out) = (input.len() / length, (length - 1) / stride + 1);
    let mut result = vec![0f32; bias.len() * out];
    let mut column = vec![0f32; channels * 3];
    for t in 0..out {
        let mid = t * stride;
        for c in 0..channels {
            let row = &input[c * length..(c + 1) * length];
            column[c * 3] = if mid > 0 { row[mid - 1] } else { 0.0 };
            column[c * 3 + 1] = row[mid];
            column[c * 3 + 2] = row.get(mid + 1).copied().unwrap_or(0.0);
        }
        for (o, b) in bias.iter().enumerate() {
            result[o * out + t] = (b + dot(&weight[o * column.len()..(o + 1) * column.len()], &column)).max(0.0);
        }
    }
    result
}

impl Voice {
    pub fn new() -> Self {
        let mut data = &include_bytes!("../assets/silero_vad_v5_16k.bin")[12..];
        let mut parts = vec![];
        while let Some((size, rest)) = data.split_first_chunk::<4>() {
            let (values, rest) = rest.split_at(u32::from_le_bytes(*size) as usize * 2);
            parts.push(values.chunks_exact(2).map(|b| half(u16::from_le_bytes([b[0], b[1]]))).collect());
            data = rest;
        }
        let waves = (0..BINS)
            .map(|bin| {
                let wave = |f: fn(f32) -> f32| (0..SIZE).map(|i| (0.5 - 0.5 * (TAU * i as f32 / SIZE as f32).cos()) * f(TAU * (bin * i % SIZE) as f32 / SIZE as f32)).collect();
                (wave(f32::cos), wave(f32::sin))
            })
            .collect();
        Self { parts, waves, past: [0.0; PAST], hidden: vec![0.0; HIDDEN], cell: vec![0.0; HIDDEN] }
    }

    pub fn hear(&mut self, chunk: &[f32]) -> f32 {
        let mut sound = self.past.to_vec();
        sound.extend_from_slice(chunk);
        self.past.copy_from_slice(&chunk[CHUNK - PAST..]);
        let end = sound.len();
        (0..PAST).for_each(|i| sound.push(sound[end - 2 - i]));
        let mut x = vec![0f32; BINS * FRAMES];
        for (bin, (cos, sin)) in self.waves.iter().enumerate() {
            for frame in 0..FRAMES {
                let part = &sound[frame * SIZE / 2..][..SIZE];
                x[bin * FRAMES + frame] = dot(part, cos).hypot(dot(part, sin));
            }
        }
        for (i, (length, stride)) in [(4, 1), (4, 2), (2, 2), (1, 1)].into_iter().enumerate() {
            x = conv(&x, length, &self.parts[i * 2], &self.parts[i * 2 + 1], stride);
        }
        let gate = |g: usize| {
            let row = g * HIDDEN..(g + 1) * HIDDEN;
            self.parts[10][g] + self.parts[11][g] + dot(&self.parts[8][row.clone()], &x) + dot(&self.parts[9][row], &self.hidden)
        };
        let gates: Vec<f32> = (0..4 * HIDDEN).map(gate).collect();
        let mut out = self.parts[13][0];
        for j in 0..HIDDEN {
            self.cell[j] = sigmoid(gates[HIDDEN + j]) * self.cell[j] + sigmoid(gates[j]) * gates[2 * HIDDEN + j].tanh();
            self.hidden[j] = sigmoid(gates[3 * HIDDEN + j]) * self.cell[j].tanh();
            out += self.parts[12][j] * self.hidden[j].max(0.0);
        }
        sigmoid(out)
    }
}
