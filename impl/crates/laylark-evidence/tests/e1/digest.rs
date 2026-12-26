use laylark_evidence::{EvidenceError, Md5Digest, Md5State};
use laylark_testkit::record_equal;

use super::{TestResult, next};

fn digest<'a>(chunks: impl IntoIterator<Item = &'a [u8]>) -> laylark_evidence::Result<Md5Digest> {
    let mut state = Md5State::new()?;
    for chunk in chunks {
        state.update(chunk)?;
    }
    state.finish()
}

#[test]
fn rfc_1321_vectors_at_every_split() -> TestResult {
    // RFC 1321, appendix A.5: https://www.rfc-editor.org/rfc/rfc1321.html#appendix-A.5
    let vectors: [(&[u8], &str); 7] = [
        (b"", "d41d8cd98f00b204e9800998ecf8427e"),
        (b"a", "0cc175b9c0f1b6a831c399e269772661"),
        (b"abc", "900150983cd24fb0d6963f7d28e17f72"),
        (b"message digest", "f96b697d7cb7938d525a2f31aaf161d0"),
        (b"abcdefghijklmnopqrstuvwxyz", "c3fcd3d76192e4007dfb496cca67e13b"),
        (
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789",
            "d174ab98d277d9f5a5611c2c9f419d9f",
        ),
        (
            b"12345678901234567890123456789012345678901234567890123456789012345678901234567890",
            "57edf4a22be3c955ac49da2e2107b67a",
        ),
    ];
    let mut recorded = String::new();
    for (input, text) in vectors {
        let expected = Md5Digest::from_hex(text)?;
        assert_eq!(expected, Md5Digest::from_bytes(expected.bytes()));
        for at in 0..=input.len() {
            let (first, last) = input.split_at(at);
            assert_eq!(digest([first, b"", last])?, expected);
        }
        let actual = digest(input.chunks(1))?;
        assert_eq!(actual, expected);
        let mut output = String::new();
        actual.write_hex(&mut output)?;
        assert_eq!(output, text);
        recorded.push_str(&output);
        recorded.push('\n');
    }
    record_equal!("e1/md5-rfc1321.txt", recorded.as_bytes())?;
    Ok(())
}

#[test]
fn binary_padding_and_seeded_chunk_boundaries() -> TestResult {
    let input: Vec<u8> = (0..8193u32).map(|i| (i ^ (i >> 7)).to_le_bytes()[0]).collect();
    // Independent reference digests of the prefixes from Python hashlib.md5.
    let references = [
        (55, "6912ee65fff2d9f9ce2508cddf8bcda0"),
        (56, "51fdd1acda72405dfdfa03fcb85896d7"),
        (57, "5320ef4c17ef34a0cf2db763338d25eb"),
        (63, "48a6295221902e8e0938f773a7185e72"),
        (64, "b2d3f56bc197fd985d5965079b5e7148"),
        (65, "8bd7053801c768420faf816fadba971c"),
        (119, "1c772251899a7ff007400b888d6b2042"),
        (120, "b7ba1efc6022e9ed272f00b8831e26e6"),
        (127, "8402b21e7bc7906493bae0dac017f1f9"),
        (128, "37eff01866ba3f538421b30b7cbefcac"),
        (129, "b4eff091d6ec0be32662af42eec82d91"),
        (8193, "375da2ef729f54f6ef30b4b7cf3d6a71"),
    ];
    let mut seed = 0xd166_4234_6262_00c5;
    let mut recorded = Vec::new();
    for (len, text) in references {
        let expected = Md5Digest::from_hex(text)?;
        let data = &input[..len];
        for _ in 0..32 {
            let mut state = Md5State::new()?;
            let mut rest = data;
            while !rest.is_empty() {
                let chunk = usize::from(next(&mut seed).to_le_bytes()[0]) + 1;
                let (left, right) = rest.split_at(chunk.min(rest.len()));
                state.update(left)?;
                rest = right;
            }
            let actual = state.finish()?;
            assert_eq!(actual, expected, "input length {len}");
            recorded.extend(actual.bytes());
        }
    }
    record_equal!("e1/md5-chunks.bin", &recorded)?;
    Ok(())
}

#[test]
fn digest_text_validation() -> TestResult {
    let lower = "d41d8cd98f00b204e9800998ecf8427e";
    let mixed = "D41d8Cd98f00B204e9800998ecf8427E";
    assert_eq!(Md5Digest::from_config_hex(mixed)?, Md5Digest::from_hex(lower)?);
    assert!(matches!(Md5Digest::from_hex(mixed), Err(EvidenceError::InvalidMd5)));
    for bad in [
        "",
        "abc",
        "d41d8cd98f00b204e9800998ecf8427e1",
        "d41d8cd98f00b204e9800998ecf8427g",
        " 41d8cd98f00b204e9800998ecf8427e",
    ] {
        assert!(matches!(Md5Digest::from_hex(bad), Err(EvidenceError::InvalidMd5)));
        assert!(matches!(Md5Digest::from_config_hex(bad), Err(EvidenceError::InvalidMd5)));
    }
    Ok(())
}
