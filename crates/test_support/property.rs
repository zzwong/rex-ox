//! Dependency-free, reproducible seeds for the bounded property suites.
#![allow(dead_code)] // Included by path; each crate uses a different subset.

use std::fmt::Debug;

pub fn seeds(default: u64) -> impl Iterator<Item = u64> {
    let override_seed = match std::env::var("REX_PROP_SEED") {
        Ok(seed) => {
            assert!(!seed.is_empty() && seed.bytes().all(|b| b.is_ascii_digit()), "REX_PROP_SEED must be decimal");
            Some(seed.parse::<u64>().expect("REX_PROP_SEED must fit in u64"))
        }
        Err(std::env::VarError::NotPresent) => None,
        Err(e) => panic!("invalid REX_PROP_SEED: {e}"),
    };
    (0..if override_seed.is_some() { 1 } else { default }).map(move |n| override_seed.unwrap_or(n))
}

pub struct SplitMix64(pub u64);

impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }

    pub fn index(&mut self, bound: usize) -> usize {
        assert!(bound > 0);
        ((u128::from(self.next()) * bound as u128) >> 64) as usize
    }

    pub fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            items.swap(i, self.index(i + 1));
        }
    }
}

pub fn check<T: Debug + PartialEq>(suite: &str, seed: u64, prefix: impl Debug, expected: T, actual: T) {
    assert!(
        expected == actual,
        "{suite}, seed {seed}, executed prefix: {prefix:?}\nexpected: {expected:?}\nactual:   {actual:?}"
    );
}
