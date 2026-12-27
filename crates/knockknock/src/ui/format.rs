//! How numbers and sizes read in the interface.

/// `12700` becomes `12,700`.
pub fn count(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() * 4 / 3);
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// Decimal units, as the design shows them.
pub fn size(bytes: u64) -> String {
    let megabytes = bytes as f64 / 1e6;
    if megabytes >= 1000. {
        format!("{:.1} GB", megabytes / 1000.)
    } else if megabytes >= 1. {
        format!("{megabytes:.0} MB")
    } else {
        format!("{:.0} KB", (megabytes * 1000.).max(1.))
    }
}

/// "1 file", "12,700 files".
pub fn files(n: u64) -> String {
    plural(n, "file")
}

pub fn plural(n: u64, noun: &str) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!("{} {noun}{s}", count(n))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_and_sizes_read_like_the_design() {
        assert_eq!(count(7), "7");
        assert_eq!(count(100_000), "100,000");
        assert_eq!(size(44_400_000_000), "44.4 GB");
        assert_eq!(size(986_000_000), "986 MB");
        assert_eq!(size(80_000), "80 KB");
    }
}
