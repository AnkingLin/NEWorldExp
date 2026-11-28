//! Tiny deterministic PRNG for entity brains and the animal spawner.
//!
//! The simulation only needs cheap, well-distributed-enough numbers for
//! wander direction, idle duration, and spawn placement. Pulling in `rand`
//! would add a dependency for a handful of LCG calls per entity per second,
//! so this module keeps the Numerical Recipes LCG the game already uses for
//! break-particle jitter. Determinism is part of the contract: two
//! [`Rng`]s seeded alike produce identical sequences, which is what makes
//! the unit tests able to lock the AI's decision order down.

/// Numerical Recipes 64-bit linear-congruential generator.
#[derive(Clone, Debug)]
pub(crate) struct Rng {
    state: u64,
}

impl Rng {
    /// Seed the generator. Even `seed == 0` is fine — the addend makes the
    /// sequence non-degenerate, but OR-ing the low bit keeps consecutive
    /// small seeds on well-separated streams anyway.
    pub(crate) fn new(seed: u64) -> Self {
        Self { state: seed | 1 }
    }

    /// Next raw 64-bit value.
    pub(crate) fn next_u64(&mut self) -> u64 {
        self.state = self
            .state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.state
    }

    /// Uniform `f64` in `[0, 1)`, built from the high 53 bits so every
    /// representable double in the range is a possible result.
    pub(crate) fn next_f64(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64) / 9_007_199_254_740_992.0
    }

    /// Uniform `f32` in `[0, 1)`.
    pub(crate) fn next_f32(&mut self) -> f32 {
        self.next_f64() as f32
    }

    /// Uniform `f64` in `[lo, hi)`.
    pub(crate) fn range_f64(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.next_f64()
    }

    /// Uniform integer in `0..limit`. `limit == 0` returns 0.
    pub(crate) fn next_index(&mut self, limit: usize) -> usize {
        if limit == 0 {
            return 0;
        }
        (self.next_u64() % limit as u64) as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_seed_same_sequence() {
        let mut a = Rng::new(0x1234_5678_9ABC_DEF0);
        let mut b = Rng::new(0x1234_5678_9ABC_DEF0);
        for _ in 0..64 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
    }

    #[test]
    fn floats_stay_in_unit_range() {
        let mut rng = Rng::new(7);
        for _ in 0..10_000 {
            let v = rng.next_f64();
            assert!((0.0..1.0).contains(&v), "out of range: {v}");
        }
    }

    #[test]
    fn range_is_bounded() {
        let mut rng = Rng::new(99);
        for _ in 0..1_000 {
            let v = rng.range_f64(-3.5, 8.25);
            assert!((-3.5..8.25).contains(&v), "out of range: {v}");
        }
    }

    #[test]
    fn index_is_bounded() {
        let mut rng = Rng::new(5);
        for _ in 0..1_000 {
            assert!(rng.next_index(3) < 3);
        }
        assert_eq!(rng.next_index(0), 0);
    }
}
