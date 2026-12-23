// Keep the Python captures intact. The native root adds two families to their help.
pub fn native_help(mut bytes: Vec<u8>) -> Vec<u8> {
    // The frozen console also exercises UTF-16LE and UTF-32LE.
    for width in [1, 2, 4] {
        let encode = |s: &str| {
            s.bytes()
                .flat_map(|b| u32::from(b).to_le_bytes().into_iter().take(width))
                .collect::<Vec<_>>()
        };
        if bytes.ends_with(&encode("runtime-manifest\n")) {
            bytes.truncate(bytes.len() - width);
            bytes.extend(encode(", settings, test\n"));
            break;
        }
    }
    bytes
}
