//! 稳定哈希（FNV-1a 64）：跨进程一致，用于内容指纹。

/// 稳定哈希（FNV-1a 64）：跨进程一致，可直接作为内容指纹。
pub fn stable_fnv1a(s: &str) -> String {
    stable_fnv1a_bytes(s.as_bytes())
}

/// 字节版（封面等二进制内容）。
pub fn stable_fnv1a_bytes(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    format!("{h:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_across_calls() {
        assert_eq!(stable_fnv1a("abc"), stable_fnv1a("abc"));
        assert_ne!(stable_fnv1a("abc"), stable_fnv1a("abd"));
    }

    #[test]
    fn empty_string_hashes_too() {
        assert_eq!(stable_fnv1a("").len(), 16);
    }
}
