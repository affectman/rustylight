//! Decode systematic GameStream erasure codes. Only missing source columns
//! participate in elimination; a complete block never enters the field math.
//!
//! The work of a repair is adding one shard, multiplied by a constant, to another, a shard's
//! length at a time. That runs on vectors where the CPU has them: a product splits into the
//! products of the low and the high nibble, each a 16-entry table lookup (`pshufb` on x86,
//! `tbl` on ARM), 16 or 32 bytes per instruction instead of one.
use std::sync::LazyLock;

struct Field {
    products: Vec<[u8; 256]>,
    inverses: [u8; 256],
    /// For each factor: its products with the 16 low nibbles, then with the 16 high nibbles.
    nibbles: Vec<[u8; 32]>,
}

static FIELD: LazyLock<Field> = LazyLock::new(|| {
    let mut exp = [0u8; 510];
    let mut log = [0usize; 256];
    let mut value = 1u16;
    for (power, slot) in exp[..255].iter_mut().enumerate() {
        *slot = value as u8;
        log[value as usize] = power;
        value <<= 1;
        if value & 256 != 0 {
            value ^= 0x11d;
        }
    }
    exp.copy_within(..255, 255);
    let mut products = vec![[0; 256]; 256];
    let mut inverses = [0; 256];
    for a in 1..256 {
        inverses[a] = exp[255 - log[a]];
        for b in 1..256 {
            products[a][b] = exp[log[a] + log[b]];
        }
    }
    let nibbles = products
        .iter()
        .map(|row| std::array::from_fn(|i| if i < 16 { row[i] } else { row[(i - 16) << 4] }))
        .collect();
    Field {
        products,
        inverses,
        nibbles,
    }
});

const AUDIO_ROWS: [[u8; 4]; 2] = [[0x77, 0x40, 0x38, 0x0e], [0xc7, 0xa7, 0x0d, 0x6c]];

#[derive(Clone, Copy)]
pub(crate) enum Code {
    Video,
    Audio,
}

impl Code {
    fn coefficient(self, parity: usize, row: usize, column: usize) -> u8 {
        match self {
            Self::Video => FIELD.inverses[(parity + column) ^ row],
            Self::Audio => AUDIO_ROWS[row][column],
        }
    }
}

/// `dst += factor × src`, byte by byte in GF(2⁸).
fn add_scaled(dst: &mut [u8], src: &[u8], factor: u8) {
    match factor {
        0 => {}
        // Adding is XOR; the compiler vectorizes this loop by itself.
        1 => {
            for (d, s) in dst.iter_mut().zip(src) {
                *d ^= s;
            }
        }
        _ => {
            let done = vector::add_scaled(dst, src, &FIELD.nibbles[factor as usize]);
            add_scaled_scalar(&mut dst[done..], &src[done..], factor);
        }
    }
}

/// The reference the vector kernels are tested against, and the tail they leave.
fn add_scaled_scalar(dst: &mut [u8], src: &[u8], factor: u8) {
    if factor != 0 {
        let products = &FIELD.products[factor as usize];
        for (d, s) in dst.iter_mut().zip(src) {
            *d ^= products[*s as usize];
        }
    }
}

/// The vector kernels. Each handles whole vectors of the common length and returns how many
/// bytes it did; the caller finishes the rest.
mod vector {
    #[cfg(target_arch = "x86_64")]
    pub(super) fn add_scaled(dst: &mut [u8], src: &[u8], table: &[u8; 32]) -> usize {
        if is_x86_feature_detected!("avx2") {
            // SAFETY: the CPU has AVX2 (and with it SSSE3).
            unsafe { x86::avx2(dst, src, table) }
        } else if is_x86_feature_detected!("ssse3") {
            // SAFETY: the CPU has SSSE3.
            unsafe { x86::ssse3(dst, src, table) }
        } else {
            0
        }
    }

    #[cfg(target_arch = "aarch64")]
    pub(super) fn add_scaled(dst: &mut [u8], src: &[u8], table: &[u8; 32]) -> usize {
        // SAFETY: every AArch64 CPU has NEON.
        unsafe { neon::add_scaled(dst, src, table) }
    }

    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    pub(super) fn add_scaled(_: &mut [u8], _: &[u8], _: &[u8; 32]) -> usize {
        0
    }

    #[cfg(target_arch = "x86_64")]
    pub(super) mod x86 {
        use std::arch::x86_64::*;

        #[target_feature(enable = "avx2")]
        pub(in super::super) unsafe fn avx2(dst: &mut [u8], src: &[u8], table: &[u8; 32]) -> usize {
            let end = dst.len().min(src.len()) / 32 * 32;
            // Loads and stores stay below `end`, within both slices; the table has 32 bytes.
            unsafe {
                let lower = _mm256_broadcastsi128_si256(_mm_loadu_si128(table.as_ptr().cast()));
                let upper =
                    _mm256_broadcastsi128_si256(_mm_loadu_si128(table.as_ptr().add(16).cast()));
                let nibble = _mm256_set1_epi8(15);
                let mut offset = 0;
                while offset < end {
                    let bytes = _mm256_loadu_si256(src.as_ptr().add(offset).cast());
                    let low = _mm256_shuffle_epi8(lower, _mm256_and_si256(bytes, nibble));
                    let high = _mm256_shuffle_epi8(
                        upper,
                        _mm256_and_si256(_mm256_srli_epi16::<4>(bytes), nibble),
                    );
                    let target = dst.as_mut_ptr().add(offset).cast::<__m256i>();
                    _mm256_storeu_si256(
                        target,
                        _mm256_xor_si256(_mm256_loadu_si256(target), _mm256_xor_si256(low, high)),
                    );
                    offset += 32;
                }
                // A last half vector, as SSSE3 does it (AVX2 implies SSSE3).
                end + ssse3(&mut dst[end..], &src[end..], table)
            }
        }

        #[target_feature(enable = "ssse3")]
        pub(in super::super) unsafe fn ssse3(
            dst: &mut [u8],
            src: &[u8],
            table: &[u8; 32],
        ) -> usize {
            let end = dst.len().min(src.len()) / 16 * 16;
            // Loads and stores stay below `end`, within both slices; the table has 32 bytes.
            unsafe {
                let lower = _mm_loadu_si128(table.as_ptr().cast());
                let upper = _mm_loadu_si128(table.as_ptr().add(16).cast());
                let nibble = _mm_set1_epi8(15);
                let mut offset = 0;
                while offset < end {
                    let bytes = _mm_loadu_si128(src.as_ptr().add(offset).cast());
                    let low = _mm_shuffle_epi8(lower, _mm_and_si128(bytes, nibble));
                    let high =
                        _mm_shuffle_epi8(upper, _mm_and_si128(_mm_srli_epi16::<4>(bytes), nibble));
                    let target = dst.as_mut_ptr().add(offset).cast::<__m128i>();
                    _mm_storeu_si128(
                        target,
                        _mm_xor_si128(_mm_loadu_si128(target), _mm_xor_si128(low, high)),
                    );
                    offset += 16;
                }
            }
            end
        }
    }

    #[cfg(target_arch = "aarch64")]
    mod neon {
        use std::arch::aarch64::*;

        pub(super) unsafe fn add_scaled(dst: &mut [u8], src: &[u8], table: &[u8; 32]) -> usize {
            let end = dst.len().min(src.len()) / 16 * 16;
            // Loads and stores stay below `end`, within both slices; the table has 32 bytes.
            unsafe {
                let lower = vld1q_u8(table.as_ptr());
                let upper = vld1q_u8(table.as_ptr().add(16));
                let nibble = vdupq_n_u8(15);
                let mut offset = 0;
                while offset < end {
                    let bytes = vld1q_u8(src.as_ptr().add(offset));
                    let low = vqtbl1q_u8(lower, vandq_u8(bytes, nibble));
                    let high = vqtbl1q_u8(upper, vshrq_n_u8::<4>(bytes));
                    let target = dst.as_mut_ptr().add(offset);
                    vst1q_u8(target, veorq_u8(vld1q_u8(target), veorq_u8(low, high)));
                    offset += 16;
                }
            }
            end
        }
    }
}

/// Source shards precede repair shards. All populated shards have equal size.
pub(crate) fn recover(code: Code, shards: &mut [Option<Vec<u8>>], data: usize) -> bool {
    let missing: Vec<_> = (0..data).filter(|&i| shards[i].is_none()).collect();
    if missing.is_empty() {
        return true;
    }
    let parity = shards.len() - data;
    let known_rows: Vec<_> = (0..parity)
        .filter(|&r| shards[data + r].is_some())
        .take(missing.len())
        .collect();
    if known_rows.len() < missing.len() {
        return false;
    }
    let width = missing.len();
    let mut equations = Vec::with_capacity(width);
    for &row in &known_rows {
        let mut rhs = shards[data + row].as_ref().unwrap().clone();
        for (column, shard) in shards[..data].iter().enumerate() {
            if let Some(bytes) = shard {
                add_scaled(&mut rhs, bytes, code.coefficient(parity, row, column));
            }
        }
        let coefficients: Vec<u8> = missing
            .iter()
            .map(|&c| code.coefficient(parity, row, c))
            .collect();
        equations.push((coefficients, rhs));
    }
    for column in 0..width {
        let Some(pivot) = (column..width).find(|&r| equations[r].0[column] != 0) else {
            return false;
        };
        equations.swap(column, pivot);
        let (above, rest) = equations.split_at_mut(column);
        let (pivot, below) = rest.split_first_mut().unwrap();
        let inverse = FIELD.inverses[pivot.0[column] as usize];
        let scale = &FIELD.products[inverse as usize];
        for v in pivot.0[column..].iter_mut().chain(&mut pivot.1) {
            *v = scale[*v as usize];
        }
        for (coefficients, rhs) in above.iter_mut().chain(below) {
            let factor = coefficients[column];
            add_scaled(&mut coefficients[column..], &pivot.0[column..], factor);
            add_scaled(rhs, &pivot.1, factor);
        }
    }
    for (column, (_, rhs)) in missing.into_iter().zip(equations) {
        shards[column] = Some(rhs);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(length: usize, mut state: u32) -> Vec<u8> {
        (0..length)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state as u8
            })
            .collect()
    }

    /// Every factor at lengths around the vector widths and a shard's: the vector kernels add
    /// exactly what the table does, the tail included.
    #[test]
    fn vector_products_match_the_tables_at_every_length_and_factor() {
        for length in (0..80).chain([1184, 1199, 1200, 1484]) {
            let src = noise(length, 0x9e37_79b9 ^ length as u32);
            let start = noise(length, 0x7f4a_7c15 ^ length as u32);
            for factor in 0..=255u8 {
                let mut expected = start.clone();
                add_scaled_scalar(&mut expected, &src, factor);
                let mut got = start.clone();
                add_scaled(&mut got, &src, factor);
                assert_eq!(got, expected, "length {length}, factor {factor}");
                #[cfg(target_arch = "x86_64")]
                {
                    let table = &FIELD.nibbles[factor as usize];
                    if is_x86_feature_detected!("ssse3") {
                        let mut got = start.clone();
                        // SAFETY: the CPU has SSSE3.
                        let done = unsafe { vector::x86::ssse3(&mut got, &src, table) };
                        add_scaled_scalar(&mut got[done..], &src[done..], factor);
                        assert_eq!(got, expected, "SSSE3, length {length}, factor {factor}");
                    }
                    if is_x86_feature_detected!("avx2") {
                        let mut got = start.clone();
                        // SAFETY: the CPU has AVX2.
                        let done = unsafe { vector::x86::avx2(&mut got, &src, table) };
                        add_scaled_scalar(&mut got[done..], &src[done..], factor);
                        assert_eq!(got, expected, "AVX2, length {length}, factor {factor}");
                    }
                }
            }
        }
    }

    /// How long recovering lost data shards takes, as the receive thread does it on a frame
    /// with losses: 3 of 167 data shards of 1200 bytes, 34 parity shards.
    ///
    /// `cargo test --release -p rustylight-stream fec_recovery_time -- --ignored --nocapture`
    #[test]
    #[ignore = "benchmark"]
    fn fec_recovery_time() {
        const DATA: usize = 167;
        const PARITY: usize = 34;
        const WIDTH: usize = 1200;
        let data: Vec<Vec<u8>> = (0..DATA).map(|i| noise(WIDTH, i as u32 + 1)).collect();
        let mut parity = vec![vec![0u8; WIDTH]; PARITY];
        for (row, repair) in parity.iter_mut().enumerate() {
            for (column, shard) in data.iter().enumerate() {
                let divisor = ((PARITY + column) ^ row) as u8;
                let coefficient = (1..=255u8)
                    .find(|&c| FIELD.products[c as usize][divisor as usize] == 1)
                    .unwrap();
                add_scaled_scalar(repair, shard, coefficient);
            }
        }
        let mut times = Vec::new();
        for _ in 0..300 {
            let mut shards: Vec<Option<Vec<u8>>> =
                data.iter().chain(&parity).cloned().map(Some).collect();
            for lost in [0, DATA / 2, DATA - 1] {
                shards[lost] = None;
            }
            let started = std::time::Instant::now();
            assert!(recover(Code::Video, &mut shards, DATA));
            times.push(started.elapsed());
            assert_eq!(shards[DATA / 2].as_deref(), Some(&data[DATA / 2][..]));
        }
        times.sort();
        println!(
            "FEC recovery, 3 of {DATA} shards lost: p50 {:.1} µs, p95 {:.1} µs",
            times[times.len() / 2].as_secs_f64() * 1e6,
            times[times.len() * 95 / 100].as_secs_f64() * 1e6
        );
    }
}
