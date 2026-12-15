//! The rows of the datasets of §11, ported from `bench/src/Rows.php` and
//! `bench/src/Rng.php`: the same seed gives the same rows as in PHP, checked
//! by `tests/bench_generator.rs`. Column i has the type i mod 5 (integer,
//! float, string, bool, date), each Value drawn in order from xorshift128+.

use cellstream::Date;

const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
const POOL: u64 = 1000;
/// The dates are 2000-01-01 plus 0 to 36,524 days.
const DAYS: u64 = 36_525;

/// xorshift128+ (shifts 23, 18, 5) of §11: the state is
/// `[seed, seed ^ 0x9E37_79B9_7F4A_7C15]`.
pub struct Rng {
    s0: u64,
    s1: u64,
}

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self {
            s0: seed,
            s1: seed ^ 0x9E37_79B9_7F4A_7C15,
        }
    }

    /// The next 64 bits: the sum of the two states before the step.
    pub fn next(&mut self) -> u64 {
        let mut s1 = self.s0;
        let s0 = self.s1;
        let result = s0.wrapping_add(s1);
        self.s0 = s0;
        s1 ^= s1 << 23;
        self.s1 = s1 ^ s0 ^ (s1 >> 18) ^ (s0 >> 5);
        result
    }

    /// The top 53 bits of the next number: 0 to 2^53 - 1.
    pub fn below53(&mut self) -> u64 {
        self.next() >> 11
    }
}

/// A generated Value. An integer stays apart from a float, which is written
/// with 2 decimals in the digest of the test.
#[derive(Debug, Clone)]
pub enum Generated {
    Integer(i64),
    Float(f64),
    String(String),
    Bool(bool),
    Date(Date),
}

/// The rows, each the list of its Values and the list of their Style
/// indexes, 0 to 7, empty without Styles.
pub struct Rows {
    rng: Rng,
    remaining: usize,
    columns: usize,
    styled: bool,
    /// The strings of the column, drawn from 1000 strings made at the start,
    /// or empty.
    pool: Vec<String>,
    /// 2000-01-01 plus the index, in days.
    dates: Vec<Date>,
}

/// What a dataset has besides its size, as the named arguments of
/// `bench/src/Dataset.php`.
#[derive(Default, Clone, Copy)]
pub struct Shape {
    /// The strings drawn from a pool of 1000.
    pub pool: bool,
    /// The Cells with Style indexes.
    pub styled: bool,
}

impl Rows {
    pub fn new(seed: u64, rows: usize, columns: usize, shape: Shape) -> Self {
        let Shape { pool, styled } = shape;
        let mut rng = Rng::new(seed);
        let pool = if pool {
            (0..POOL)
                .map(|_| {
                    let length = rng.below53();
                    string(&mut rng, length)
                })
                .collect()
        } else {
            Vec::new()
        };
        Self {
            rng,
            remaining: rows,
            columns,
            styled,
            pool,
            dates: dates(),
        }
    }
}

impl Iterator for Rows {
    type Item = (Vec<Generated>, Vec<u8>);

    fn next(&mut self) -> Option<Self::Item> {
        if self.remaining == 0 {
            return None;
        }
        self.remaining -= 1;
        let mut values = Vec::with_capacity(self.columns);
        let mut styles = Vec::new();
        for column in 0..self.columns {
            let u = self.rng.below53();
            values.push(match column % 5 {
                0 => {
                    Generated::Integer(i64::try_from(u % 2_000_001).unwrap_or_default() - 1_000_000)
                }
                1 => Generated::Float(
                    f64::from(u32::try_from(u % 100_000_000).unwrap_or_default()) / 100.0,
                ),
                2 if self.pool.is_empty() => Generated::String(string(&mut self.rng, u)),
                2 => Generated::String(self.pool[index(u % POOL)].clone()),
                3 => Generated::Bool(u % 2 == 1),
                _ => Generated::Date(self.dates[index(u % DAYS)]),
            });
            if self.styled {
                styles.push(u8::try_from(self.rng.below53() % 8).unwrap_or_default());
            }
        }
        Some((values, styles))
    }
}

/// `n`, already below a small modulus, as an index.
fn index(n: u64) -> usize {
    usize::try_from(n).unwrap_or_default()
}

/// 8 to 24 characters of [a-zA-Z0-9]: the length from `length`, then 8
/// characters from each next number, in base 62 from the least significant
/// digit.
fn string(rng: &mut Rng, length: u64) -> String {
    let length = 8 + index(length % 17);
    let mut string = String::with_capacity(length + 7);
    while string.len() < length {
        let mut u = rng.below53();
        for _ in 0..8 {
            string.push(char::from(ALPHABET[index(u % 62)]));
            u /= 62;
        }
    }
    string.truncate(length);
    string
}

/// The 36,525 days from 2000-01-01, walked one by one.
fn dates() -> Vec<Date> {
    let mut dates = Vec::with_capacity(index(DAYS));
    let (mut year, mut month, mut day) = (2000_u16, 1_u8, 1_u8);
    while dates.len() < index(DAYS) {
        dates.extend(Date::new(year, month, day));
        let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
        let last = match month {
            2 if leap => 29,
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        };
        day += 1;
        if day > last {
            day = 1;
            month += 1;
            if month > 12 {
                month = 1;
                year += 1;
            }
        }
    }
    dates
}
