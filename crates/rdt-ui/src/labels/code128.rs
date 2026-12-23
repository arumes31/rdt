//! Code 128 barcodes: any printable ASCII text, numbers in pairs of digits.

/// Widths of the six bars and gaps of each symbol, beginning with a bar. 103 to 105 start sets A, B and C.
const SYMBOLS: [&str; 106] = [
    "212222", "222122", "222221", "121223", "121322", "131222", "122213", "122312", "132212", "221213", "221312",
    "231212", "112232", "122132", "122231", "113222", "123122", "123221", "223211", "221132", "221231", "213212",
    "223112", "312131", "311222", "321122", "321221", "312212", "322112", "322211", "212123", "212321", "232121",
    "111323", "131123", "131321", "112313", "132113", "132311", "211313", "231113", "231311", "112133", "112331",
    "132131", "113123", "113321", "133121", "313121", "211331", "231131", "213113", "213311", "213131", "311123",
    "311321", "331121", "312113", "312311", "332111", "314111", "221411", "431111", "111224", "111422", "121124",
    "121421", "141122", "141221", "112214", "112412", "122114", "122411", "142112", "142211", "241211", "221114",
    "413111", "241112", "134111", "111242", "121142", "121241", "114212", "124112", "124211", "411212", "421112",
    "421211", "212141", "214121", "412121", "111143", "111341", "131141", "114113", "114311", "411113", "411311",
    "113141", "114131", "311141", "411131", "211412", "211214", "211232",
];
const STOP: &str = "2331112";
const START_B: usize = 104;
const START_C: usize = 105;

fn symbols(text: &str) -> Option<Vec<usize>> {
    let bytes = text.as_bytes();
    if bytes.is_empty() || bytes.len() > 80 || !bytes.iter().all(|b| (32..127).contains(b)) {
        return None;
    }
    let mut out = if bytes.len() >= 4 && bytes.len().is_multiple_of(2) && bytes.iter().all(u8::is_ascii_digit) {
        let pairs = bytes
            .chunks(2)
            .map(|pair| usize::from(pair[0] - b'0') * 10 + usize::from(pair[1] - b'0'));
        std::iter::once(START_C).chain(pairs).collect::<Vec<_>>()
    } else {
        std::iter::once(START_B)
            .chain(bytes.iter().map(|b| usize::from(b - 32)))
            .collect()
    };
    let sum: usize = out[0] + out.iter().enumerate().map(|(at, value)| at * value).sum::<usize>();
    out.push(sum % 103);
    Some(out)
}

/// The modules from left to right, `true` for a bar. `None` for text the code cannot hold.
pub(super) fn encode(text: &str) -> Option<Vec<bool>> {
    let symbols = symbols(text)?;
    let widths = symbols.iter().map(|value| SYMBOLS[*value]).chain([STOP]);
    let mut out = Vec::new();
    for symbol in widths {
        for (at, width) in symbol.bytes().enumerate() {
            out.extend(std::iter::repeat_n(at % 2 == 0, usize::from(width - b'0')));
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symbols_and_check_digits_are_those_of_the_standard() {
        assert!(SYMBOLS.iter().all(|s| s.bytes().map(|b| b - b'0').sum::<u8>() == 11));
        let mut all = SYMBOLS.to_vec();
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), SYMBOLS.len());
        // The usual example: "PJJ123C" in set B has the check symbol 55.
        assert_eq!(symbols("PJJ123C").unwrap().last(), Some(&55));
        assert_eq!(symbols("1234").unwrap(), [105, 12, 34, (105 + 12 + 68) % 103]);
        assert_eq!(encode("AB").unwrap().len(), 4 * 11 + 13);
        assert!(encode("").is_none() && encode("ä").is_none());
    }
}
