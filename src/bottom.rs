const VALUES: [(&str, u16); 5] = [("🫂", 200), ("💖", 50), ("✨", 10), ("🥺", 5), (",", 1)];
const ZERO: &str = "❤️";
const END: &str = "👉👈";
const LIMIT: usize = 4096;

pub(crate) fn encode(text: &str) -> Option<String> {
    let mut encoded = String::new();
    let mut units = 0;
    for mut byte in text.bytes().map(u16::from) {
        if byte == 0 {
            encoded.push_str(ZERO);
            units += 2;
        } else {
            for (symbol, value) in VALUES {
                while byte >= value {
                    encoded.push_str(symbol);
                    units += if matches!(value, 1 | 10) { 1 } else { 2 };
                    byte -= value;
                }
            }
        }
        encoded.push_str(END);
        units += 4;
        if units > LIMIT {
            return None;
        }
    }
    Some(encoded)
}

pub(crate) fn decode(text: &str) -> Option<String> {
    let text = text.strip_suffix(END)?;
    let bytes = text
        .split(END)
        .map(|mut group| {
            if group == ZERO {
                return Some(0);
            }
            let mut sum = 0u16;
            let mut previous = 200;
            while !group.is_empty() {
                let (rest, value) = VALUES.iter().find_map(|&(symbol, value)| {
                    group.strip_prefix(symbol).map(|rest| (rest, value))
                })?;
                if value > previous || sum + value > 255 {
                    return None;
                }
                sum += value;
                previous = value;
                group = rest;
            }
            (sum != 0).then_some(sum as u8)
        })
        .collect::<Option<Vec<_>>>()?;
    let decoded = String::from_utf8(bytes).ok()?;
    (!decoded.trim().is_empty()
        && decoded
            .chars()
            .all(|c| !c.is_control() || matches!(c, '\n' | '\t' | '\r')))
    .then_some(decoded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_multibyte_text_and_rejects_chat_emoji() {
        let text = "¡FOSC! 🦈\n";
        assert_eq!(decode(&encode(text).unwrap()).as_deref(), Some(text));
        for invalid in ["🥺👉👈", "👉👈", "💖", "💖👉👈👉👈", ",💖👉👈", "🫂🫂👉👈"]
        {
            assert_eq!(decode(invalid), None, "{invalid}");
        }
    }

    #[test]
    fn refuses_oversized_encoding_without_splitting_a_byte() {
        assert!(encode(&"P".repeat(455)).is_some());
        assert!(encode(&"P".repeat(456)).is_none());
    }
}
