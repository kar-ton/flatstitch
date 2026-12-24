//! Processor-specific kernels of flatstitch (TZ 2.1, Ш-2, Ш-9). This is
//! the only crate of the workspace with `unsafe` code; every kernel has a
//! portable version that gives the same result, and the AVX2 one is
//! chosen at run time, so the package still runs on processors without
//! it.

/// Have glibc return large freed blocks to the system at once.
///
/// By default it raises its limit for that up to 32 MiB as such blocks are
/// freed, and then keeps them in the heap of the thread that asked, where
/// the next step cannot use them. With [`release_free_memory`] this
/// takes the peak on s30 from 0.83 to 0.63 GB. A
/// limit much below 16 MiB costs time, as every new block is cleared by
/// the system. The setting is for the whole process; does nothing with
/// other C libraries.
pub fn return_large_blocks() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        extern "C" {
            fn mallopt(param: i32, value: i32) -> i32;
        }
        const M_MMAP_THRESHOLD: i32 = -3;
        static ONCE: std::sync::Once = std::sync::Once::new();
        // SAFETY: mallopt(3) takes two integers and locks the allocator;
        // a refused value changes nothing.
        ONCE.call_once(|| unsafe {
            mallopt(M_MMAP_THRESHOLD, 16 << 20);
        });
    }
}

/// Give the smaller freed blocks back too; see [`return_large_blocks`].
/// Worth calling between stages, not in a loop: the pages have to be
/// cleared again when reused.
pub fn release_free_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        extern "C" {
            fn malloc_trim(pad: usize) -> i32;
        }
        // SAFETY: malloc_trim(3) has no preconditions and is thread-safe.
        unsafe {
            malloc_trim(0);
        }
    }
}

/// Nearest and second-nearest train descriptor of one query descriptor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Knn2 {
    /// Index of the nearest train descriptor; `u32::MAX` if there is none.
    pub best: u32,
    /// Its Euclidean distance.
    pub best_dist: f32,
    /// Index of the second nearest; `u32::MAX` if there is none.
    pub second: u32,
    /// Its Euclidean distance; `f32::MAX` if there is none.
    pub second_dist: f32,
}

impl Knn2 {
    const NONE: Knn2 = Knn2 {
        best: u32::MAX,
        best_dist: f32::MAX,
        second: u32::MAX,
        second_dist: f32::MAX,
    };
}

/// Train descriptors compared with one query before moving to the next:
/// 256 × 128 bytes stay in the L1/L2 cache.
const BLOCK: usize = 256;

/// Running two best of one query, kept the way OpenCV's `BFMatcher`
/// (`batchDistance` with K = 2) keeps them: distances are compared as
/// `f32` square roots, and a later train descriptor at an equal distance
/// does not replace an earlier one. Neighbouring integer squares can share
/// a root, so comparing the integers alone would differ.
#[derive(Clone, Copy)]
struct Best {
    k: Knn2,
    /// Squared distances of `k.best` and `k.second`.
    best_sq: u32,
    second_sq: u32,
}

impl Best {
    const NEW: Best = Best {
        k: Knn2::NONE,
        best_sq: u32::MAX,
        second_sq: u32::MAX,
    };

    #[inline(always)]
    fn offer(&mut self, j: usize, sq: u32) {
        // The root is monotonic: a larger square cannot have a smaller
        // root, so most candidates are rejected without one.
        if sq > self.second_sq {
            return;
        }
        let d = (sq as f32).sqrt();
        if d >= self.k.second_dist {
            return;
        }
        if d < self.k.best_dist {
            self.k.second = self.k.best;
            self.k.second_dist = self.k.best_dist;
            self.second_sq = self.best_sq;
            self.k.best = j as u32;
            self.k.best_dist = d;
            self.best_sq = sq;
        } else {
            self.k.second = j as u32;
            self.k.second_dist = d;
            self.second_sq = sq;
        }
    }
}

/// Squared Euclidean distance of two descriptors, portable version.
/// Written in 16-byte lanes so the compiler vectorises it with the
/// instructions every x86-64 processor has (SSE2).
#[inline(always)]
fn dist_sq_scalar(a: &[u8], b: &[u8]) -> u32 {
    let mut acc = [0i32; 16];
    let (ca, ra) = a.as_chunks::<16>();
    let (cb, rb) = b.as_chunks::<16>();
    for (x, y) in ca.iter().zip(cb) {
        for k in 0..16 {
            let d = i32::from(i16::from(x[k]) - i16::from(y[k]));
            acc[k] += d * d;
        }
    }
    let tail: u32 = ra
        .iter()
        .zip(rb)
        .map(|(&x, &y)| u32::from(x.abs_diff(y)).pow(2))
        .sum();
    acc.iter().sum::<i32>() as u32 + tail
}

/// Shared loop of both versions: blocks of train descriptors, every
/// query against the block, distances from `dist`.
#[inline(always)]
fn knn2_with(
    query: &[u8],
    train: &[u8],
    dim: usize,
    dist: impl Fn(&[u8], &[u8]) -> u32,
) -> Vec<Knn2> {
    if dim == 0 {
        return Vec::new();
    }
    let nq = query.len() / dim;
    let nt = train.len() / dim;
    let mut best = vec![Best::NEW; nq];
    for j0 in (0..nt).step_by(BLOCK) {
        let j1 = (j0 + BLOCK).min(nt);
        for (i, b) in best.iter_mut().enumerate() {
            let q = &query[i * dim..(i + 1) * dim];
            for j in j0..j1 {
                b.offer(j, dist(q, &train[j * dim..(j + 1) * dim]));
            }
        }
    }
    best.into_iter().map(|b| b.k).collect()
}

/// [`knn2`], portable version.
pub fn knn2_scalar(query: &[u8], train: &[u8], dim: usize) -> Vec<Knn2> {
    knn2_with(query, train, dim, dist_sq_scalar)
}

#[cfg(target_arch = "x86_64")]
mod avx2 {
    use std::arch::x86_64::*;

    /// Squared distance of two descriptors whose length is a multiple of
    /// 32. Bytes are widened to 16 bits, so differences and their
    /// squares never overflow.
    ///
    /// # Safety
    /// The processor must support AVX2, and `a.len() == b.len()`.
    #[target_feature(enable = "avx2")]
    pub unsafe fn dist_sq(a: &[u8], b: &[u8]) -> u32 {
        debug_assert_eq!(a.len(), b.len());
        debug_assert_eq!(a.len() % 32, 0);
        let zero = _mm256_setzero_si256();
        let mut acc = _mm256_setzero_si256();
        for k in (0..a.len()).step_by(32) {
            // SAFETY: k + 32 <= len for both slices; loadu has no
            // alignment requirement.
            let (x, y) = unsafe {
                (
                    _mm256_loadu_si256(a.as_ptr().add(k).cast()),
                    _mm256_loadu_si256(b.as_ptr().add(k).cast()),
                )
            };
            // |x - y| per byte, then widened to 16 bits and squared.
            let d = _mm256_or_si256(_mm256_subs_epu8(x, y), _mm256_subs_epu8(y, x));
            let lo = _mm256_unpacklo_epi8(d, zero);
            let hi = _mm256_unpackhi_epi8(d, zero);
            acc = _mm256_add_epi32(acc, _mm256_madd_epi16(lo, lo));
            acc = _mm256_add_epi32(acc, _mm256_madd_epi16(hi, hi));
        }
        let s = _mm_add_epi32(
            _mm256_castsi256_si128(acc),
            _mm256_extracti128_si256(acc, 1),
        );
        let s = _mm_add_epi32(s, _mm_shuffle_epi32(s, 0x4e));
        let s = _mm_add_epi32(s, _mm_shuffle_epi32(s, 0xb1));
        _mm_cvtsi128_si32(s) as u32
    }

    /// # Safety
    /// The processor must support AVX2, and `dim` must be a multiple of 32.
    #[target_feature(enable = "avx2")]
    pub unsafe fn knn2(query: &[u8], train: &[u8], dim: usize) -> Vec<super::Knn2> {
        // SAFETY: the caller guarantees AVX2; slices passed to dist_sq
        // are both `dim` long.
        super::knn2_with(query, train, dim, |a, b| unsafe { dist_sq(a, b) })
    }
}

#[cfg(target_arch = "x86_64")]
mod sse2 {
    use std::arch::x86_64::*;

    /// Squared distance of two descriptors whose length is a multiple of
    /// 16; the same computation as the AVX2 version, 16 bytes at a time.
    ///
    /// # Safety
    /// `a.len() == b.len()`. SSE2 is part of every x86-64 processor.
    #[target_feature(enable = "sse2")]
    pub unsafe fn dist_sq(a: &[u8], b: &[u8]) -> u32 {
        debug_assert_eq!(a.len(), b.len());
        debug_assert_eq!(a.len() % 16, 0);
        let zero = _mm_setzero_si128();
        let mut acc = _mm_setzero_si128();
        for k in (0..a.len()).step_by(16) {
            // SAFETY: k + 16 <= len for both slices; loadu has no
            // alignment requirement.
            let (x, y) = unsafe {
                (
                    _mm_loadu_si128(a.as_ptr().add(k).cast()),
                    _mm_loadu_si128(b.as_ptr().add(k).cast()),
                )
            };
            let d = _mm_or_si128(_mm_subs_epu8(x, y), _mm_subs_epu8(y, x));
            let lo = _mm_unpacklo_epi8(d, zero);
            let hi = _mm_unpackhi_epi8(d, zero);
            acc = _mm_add_epi32(acc, _mm_madd_epi16(lo, lo));
            acc = _mm_add_epi32(acc, _mm_madd_epi16(hi, hi));
        }
        let s = _mm_add_epi32(acc, _mm_shuffle_epi32(acc, 0x4e));
        let s = _mm_add_epi32(s, _mm_shuffle_epi32(s, 0xb1));
        _mm_cvtsi128_si32(s) as u32
    }

    /// # Safety
    /// `dim` must be a multiple of 16.
    #[target_feature(enable = "sse2")]
    pub unsafe fn knn2(query: &[u8], train: &[u8], dim: usize) -> Vec<super::Knn2> {
        // SAFETY: slices passed to dist_sq are both `dim` long.
        super::knn2_with(query, train, dim, |a, b| unsafe { dist_sq(a, b) })
    }
}

/// [`knn2`] with SSE2, which every x86-64 processor has, or `None` on
/// other processors or if `dim` is not a multiple of 16.
pub fn knn2_sse2(query: &[u8], train: &[u8], dim: usize) -> Option<Vec<Knn2>> {
    #[cfg(target_arch = "x86_64")]
    {
        if dim > 0 && dim.is_multiple_of(16) {
            // SAFETY: SSE2 is in the x86-64 baseline; dim is a multiple
            // of 16.
            return Some(unsafe { sse2::knn2(query, train, dim) });
        }
    }
    let _ = (query, train, dim);
    None
}

/// [`knn2`] with AVX2, or `None` if the processor lacks it or `dim` is
/// not a multiple of 32.
pub fn knn2_avx2(query: &[u8], train: &[u8], dim: usize) -> Option<Vec<Knn2>> {
    #[cfg(target_arch = "x86_64")]
    {
        if dim > 0 && dim.is_multiple_of(32) && std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: AVX2 is present and dim is a multiple of 32.
            return Some(unsafe { avx2::knn2(query, train, dim) });
        }
    }
    let _ = (query, train, dim);
    None
}

/// For each query descriptor, its nearest and second-nearest train
/// descriptor by Euclidean distance, exactly as OpenCV's `BFMatcher`
/// (`NORM_L2`, k = 2) finds them for the same values given as `f32`.
/// Descriptors are `dim` bytes each, one after another. Chooses at run
/// time: AVX2 if the processor has it, else SSE2 on x86-64, else the
/// portable version.
pub fn knn2(query: &[u8], train: &[u8], dim: usize) -> Vec<Knn2> {
    knn2_avx2(query, train, dim)
        .or_else(|| knn2_sse2(query, train, dim))
        .unwrap_or_else(|| knn2_scalar(query, train, dim))
}

/// Which version [`knn2`] uses on this processor for `dim`-byte
/// descriptors: `"avx2"`, `"sse2"` or `"portable"`.
pub fn kernel(dim: usize) -> &'static str {
    if knn2_avx2(&[], &[], dim).is_some() {
        "avx2"
    } else if knn2_sse2(&[], &[], dim).is_some() {
        "sse2"
    } else {
        "portable"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Small deterministic generator for test data.
    struct Lcg(u64);
    impl Lcg {
        fn byte(&mut self) -> u8 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 56) as u8
        }
    }

    /// Plain reference: every distance as an f32 root, the OpenCV rule
    /// for keeping the two best.
    fn reference(query: &[u8], train: &[u8], dim: usize) -> Vec<Knn2> {
        let nt = train.len() / dim;
        query
            .chunks(dim)
            .map(|q| {
                let mut k = Knn2::NONE;
                for j in 0..nt {
                    let d = (dist_sq_scalar(q, &train[j * dim..(j + 1) * dim]) as f32).sqrt();
                    if d < k.second_dist {
                        if d < k.best_dist {
                            k.second = k.best;
                            k.second_dist = k.best_dist;
                            k.best = j as u32;
                            k.best_dist = d;
                        } else {
                            k.second = j as u32;
                            k.second_dist = d;
                        }
                    }
                }
                k
            })
            .collect()
    }

    fn data(n: usize, dim: usize, seed: u64, levels: u8) -> Vec<u8> {
        let mut r = Lcg(seed);
        (0..n * dim).map(|_| r.byte() % levels).collect()
    }

    #[test]
    fn same_as_reference_with_ties() {
        let dim = 128;
        // Few levels make many equal distances; repeated rows make
        // exact duplicates.
        for (levels, seed) in [(2u8, 1u64), (3, 2), (255, 3)] {
            let mut train = data(700, dim, seed, levels);
            let dup = train[..dim * 5].to_vec();
            train.extend_from_slice(&dup);
            train.extend_from_slice(&dup);
            let query = data(300, dim, seed + 10, levels);
            let want = reference(&query, &train, dim);
            assert_eq!(knn2_scalar(&query, &train, dim), want, "levels {levels}");
            if let Some(got) = knn2_avx2(&query, &train, dim) {
                assert_eq!(got, want, "AVX2, levels {levels}");
            }
            if let Some(got) = knn2_sse2(&query, &train, dim) {
                assert_eq!(got, want, "SSE2, levels {levels}");
            }
        }
    }

    /// Large distances, where neighbouring squares share an f32 root.
    #[test]
    fn same_as_reference_far_apart() {
        let dim = 128;
        let mut r = Lcg(9);
        let train: Vec<u8> = (0..400 * dim)
            .map(|_| {
                if r.byte() < 128 {
                    255 - r.byte() % 3
                } else {
                    r.byte() % 3
                }
            })
            .collect();
        let query: Vec<u8> = (0..200 * dim).map(|_| r.byte() % 3).collect();
        let want = reference(&query, &train, dim);
        assert_eq!(knn2_scalar(&query, &train, dim), want);
        if let Some(got) = knn2_avx2(&query, &train, dim) {
            assert_eq!(got, want);
        }
        if let Some(got) = knn2_sse2(&query, &train, dim) {
            assert_eq!(got, want);
        }
    }

    #[test]
    fn avx2_distance_matches_scalar() {
        let a = data(1, 128, 5, 255);
        let b = data(1, 128, 6, 255);
        let want = (dist_sq_scalar(&a, &b) as f32).sqrt();
        for k in [knn2_avx2(&a, &b, 128), knn2_sse2(&a, &b, 128)]
            .into_iter()
            .flatten()
        {
            assert_eq!(k[0].best_dist, want);
        }
        assert_eq!(dist_sq_scalar(&[255; 128], &[0; 128]), 128 * 255 * 255);
    }

    #[test]
    fn edge_cases() {
        assert!(knn2(&[], &[1; 128], 128).is_empty());
        let one = knn2(&[1; 128], &[1; 128], 128);
        assert_eq!(one[0].best, 0);
        assert_eq!(one[0].second, u32::MAX);
        assert!(knn2_scalar(&[1; 4], &[1; 4], 0).is_empty());
        // Odd dimensions fall back to the portable version.
        assert!(knn2_avx2(&[1; 5], &[1; 5], 5).is_none());
        assert!(knn2_sse2(&[1; 5], &[1; 5], 5).is_none());
        assert_eq!(kernel(5), "portable");
        assert_eq!(knn2(&[1; 5], &[2; 5], 5)[0].best_dist, 5f32.sqrt());
    }
}
