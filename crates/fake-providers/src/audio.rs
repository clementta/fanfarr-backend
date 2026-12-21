//! Tiny but structurally valid audio files for import tests.

/// A FLAC file with only a STREAMINFO block (44.1 kHz, stereo, 16-bit) describing
/// `duration_ms` of audio. Tag libraries read its duration; players will not play it.
pub fn flac(duration_ms: u64) -> Vec<u8> {
    const RATE: u64 = 44_100;
    let samples = duration_ms * RATE / 1000;
    let mut bytes = b"fLaC".to_vec();
    // Last-metadata-block flag + type 0 (STREAMINFO), 34-byte body.
    bytes.extend_from_slice(&[0x80, 0, 0, 34]);
    bytes.extend_from_slice(&4096u16.to_be_bytes());
    bytes.extend_from_slice(&4096u16.to_be_bytes());
    bytes.extend_from_slice(&[0; 6]);
    let packed = (RATE << 44) | (1 << 41) | (15 << 36) | (samples & 0xF_FFFF_FFFF);
    bytes.extend_from_slice(&packed.to_be_bytes());
    bytes.extend_from_slice(&[0; 16]);
    bytes
}

/// A minimal JPEG (SOI + JFIF header + EOI). Not decodable, enough for tag embedding tests.
pub fn jpeg() -> Vec<u8> {
    vec![
        0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00, 0x01, 0x01, 0x00, 0x00,
        0x01, 0x00, 0x01, 0x00, 0x00, 0xFF, 0xD9,
    ]
}
