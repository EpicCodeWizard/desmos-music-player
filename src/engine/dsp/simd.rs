//! The few vector operations the engine needs, chosen at run time.

/// True when the processor has AVX2 and FMA. The answer is cached by the standard library.
#[inline]
pub fn has_avx2() -> bool {
    #[cfg(target_arch = "x86_64")]
    return is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma");
    #[cfg(not(target_arch = "x86_64"))]
    false
}

/// Defines `$name`, which runs `$body` compiled for AVX2 and FMA where the processor has them.
/// `$body` must be `#[inline(always)]`, or it would keep its portable instructions.
macro_rules! on_best_cpu {
    ($(#[$meta:meta])* $vis:vis fn $name:ident($($arg:ident: $ty:ty),* $(,)?) $(-> $ret:ty)? = $body:path, $portable:path) => {
        $(#[$meta])*
        #[inline]
        $vis fn $name($($arg: $ty),*) $(-> $ret)? {
            #[cfg(target_arch = "x86_64")]
            {
                #[target_feature(enable = "avx2,fma")]
                fn avx2($($arg: $ty),*) $(-> $ret)? {
                    $body($($arg),*)
                }
                if $crate::engine::dsp::simd::has_avx2() {
                    // SAFETY: the processor was just found to have these instructions
                    return unsafe { avx2($($arg),*) };
                }
            }
            $portable($($arg),*)
        }
    };
}
pub(crate) use on_best_cpu;

/// `a * b + c`, fused only where that is one instruction; elsewhere it would be a slow call.
#[inline(always)]
pub fn mul_add<const FMA: bool>(a: f32, b: f32, c: f32) -> f32 {
    if FMA { a.mul_add(b, c) } else { a * b + c }
}

/// Unlike `f32::max` this is a single instruction, as no value here is ever NaN.
#[inline(always)]
pub fn larger(a: f32, b: f32) -> f32 {
    if a > b { a } else { b }
}

#[inline(always)]
pub fn smaller(a: f32, b: f32) -> f32 {
    if a < b { a } else { b }
}

use std::hint::select_unpredictable;

/// Several numbers that go through the same steps together.
pub trait Lanes: Copy {
    const COUNT: usize;
    fn splat(v: f64) -> Self;
    fn load(from: &[f64]) -> Self;
    fn add(self, other: Self) -> Self;
    fn sub(self, other: Self) -> Self;
    fn mul(self, other: Self) -> Self;
    fn max(self, other: Self) -> Self;
    fn min(self, other: Self) -> Self;
    /// Rounded to what an `f32` can hold.
    fn rounded(self) -> Self;
    /// Per lane: `if a > b { yes } else { no }`, for two pairs of results.
    fn choose(a: Self, b: Self, yes: (Self, Self), no: (Self, Self)) -> (Self, Self);
    /// Per lane, the pair with the higher first number; `other` if they are equal.
    fn best(self, at: Self, other: (Self, Self)) -> (Self, Self);
    fn any_above(self, other: Self) -> bool;
    fn store(self, to: &mut [f64]);
    /// Stores whole numbers from 0 to 65535.
    fn store_u16(self, to: &mut [u16]);
}

impl Lanes for f64 {
    const COUNT: usize = 1;
    #[inline(always)]
    fn splat(v: f64) -> f64 {
        v
    }
    #[inline(always)]
    fn load(from: &[f64]) -> f64 {
        from[0]
    }
    #[inline(always)]
    fn add(self, other: f64) -> f64 {
        self + other
    }
    #[inline(always)]
    fn sub(self, other: f64) -> f64 {
        self - other
    }
    #[inline(always)]
    fn mul(self, other: f64) -> f64 {
        self * other
    }
    #[inline(always)]
    fn max(self, other: f64) -> f64 {
        if self > other { self } else { other }
    }
    #[inline(always)]
    fn min(self, other: f64) -> f64 {
        if self < other { self } else { other }
    }
    #[inline(always)]
    fn rounded(self) -> f64 {
        self as f32 as f64
    }
    #[inline(always)]
    fn choose(a: f64, b: f64, yes: (f64, f64), no: (f64, f64)) -> (f64, f64) {
        (select_unpredictable(a > b, yes.0, no.0), select_unpredictable(a > b, yes.1, no.1))
    }
    #[inline(always)]
    fn best(self, at: f64, other: (f64, f64)) -> (f64, f64) {
        (Lanes::max(self, other.0), select_unpredictable(self > other.0, at, other.1))
    }
    #[inline(always)]
    fn any_above(self, other: f64) -> bool {
        self > other
    }
    #[inline(always)]
    fn store(self, to: &mut [f64]) {
        to[0] = self;
    }
    #[inline(always)]
    fn store_u16(self, to: &mut [u16]) {
        to[0] = self as u16;
    }
}

#[cfg(target_arch = "x86_64")]
mod avx {
    use super::Lanes;
    use std::arch::x86_64::*;

    // SAFETY, for all of these: only code compiled for AVX2 uses this type, and
    // `on_best_cpu` runs that code only where the processor has AVX2.
    impl Lanes for __m256d {
        const COUNT: usize = 4;
        #[inline(always)]
        fn splat(v: f64) -> Self {
            unsafe { _mm256_set1_pd(v) }
        }
        #[inline(always)]
        fn load(from: &[f64]) -> Self {
            assert!(from.len() >= 4);
            unsafe { _mm256_loadu_pd(from.as_ptr()) }
        }
        #[inline(always)]
        fn add(self, other: Self) -> Self {
            unsafe { _mm256_add_pd(self, other) }
        }
        #[inline(always)]
        fn sub(self, other: Self) -> Self {
            unsafe { _mm256_sub_pd(self, other) }
        }
        #[inline(always)]
        fn mul(self, other: Self) -> Self {
            unsafe { _mm256_mul_pd(self, other) }
        }
        #[inline(always)]
        fn max(self, other: Self) -> Self {
            unsafe { _mm256_max_pd(self, other) }
        }
        #[inline(always)]
        fn min(self, other: Self) -> Self {
            unsafe { _mm256_min_pd(self, other) }
        }
        #[inline(always)]
        fn rounded(self) -> Self {
            unsafe { _mm256_cvtps_pd(_mm256_cvtpd_ps(self)) }
        }
        #[inline(always)]
        fn choose(a: Self, b: Self, yes: (Self, Self), no: (Self, Self)) -> (Self, Self) {
            unsafe {
                let mask = _mm256_cmp_pd::<_CMP_GT_OQ>(a, b);
                (_mm256_blendv_pd(no.0, yes.0, mask), _mm256_blendv_pd(no.1, yes.1, mask))
            }
        }
        #[inline(always)]
        fn best(self, at: Self, other: (Self, Self)) -> (Self, Self) {
            unsafe {
                let mask = _mm256_cmp_pd::<_CMP_GT_OQ>(self, other.0);
                (_mm256_max_pd(self, other.0), _mm256_blendv_pd(other.1, at, mask))
            }
        }
        #[inline(always)]
        fn any_above(self, other: Self) -> bool {
            unsafe { _mm256_movemask_pd(_mm256_cmp_pd::<_CMP_GT_OQ>(self, other)) != 0 }
        }
        #[inline(always)]
        fn store(self, to: &mut [f64]) {
            assert!(to.len() >= 4);
            unsafe { _mm256_storeu_pd(to.as_mut_ptr(), self) }
        }
        #[inline(always)]
        fn store_u16(self, to: &mut [u16]) {
            assert!(to.len() >= 4);
            unsafe {
                let whole = _mm256_cvttpd_epi32(self);
                _mm_storel_epi64(to.as_mut_ptr().cast(), _mm_packus_epi32(whole, whole));
            }
        }
    }
}
