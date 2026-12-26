use std::io;

use laylark_diag::render;
use laylark_syntax::{Boundary, ElementId, ParseOptions, ResolveOptions, parse, resolve};

use super::{assert_coverage, source};

#[test]
fn fixed_seed_byte_mutations_keep_all_leaves() -> io::Result<()> {
    const SEEDS: &[&[u8]] = &[
        b"from __future__ import laylark_0_2\r\nif True:\r\n\tx = f'{{start}}{[2][0]}' # field\r\ny = .1e-2\n",
        b"from __future__ import laylark_0_2\npackage(name='p', version='1')\nload('x.lyk', f='fn')\ny = b'\\u1234'",
        "from __future__ import laylark_0_2\r# 雪\rdef f(x = (1,)):\r    return r'''\ntext  \n'''".as_bytes(),
        b"\nfrom __future__ import laylark_0_2\n@cell(name='P{1+n}',tech=BaseTech)\ndef P(n=2):\n    x = {i:i+1 for i in range(n)}\n",
    ];
    const JUNK: &[&[u8]] =
        &[b"\xff\x80", b"\r\n", b"(", b"})", b"\\", b"\t ", b"#x", b"0b11", b"'''", b"else:"];
    let seeds = [
        0xb1a7_5e1d_2026_120bu64,
        0x7cf3_2ace_fa71_4c19,
        0x4c61_de59_30a4_17b8,
        0x85f4_73eb_a182_bfa1,
    ];
    for (sample, mut rng) in seeds.into_iter().enumerate() {
        let mut witness = Witness(0xcbf2_9ce4_8422_2325);
        for i in 0..2500 {
            let mut bytes = SEEDS[(sample + i) % SEEDS.len()].to_vec();
            for _ in 0..(1 + i % 8) {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                let [choice, lo, hi, value, count, ..] = rng.to_le_bytes();
                let at = usize::from(u16::from_le_bytes([lo, hi])) % (bytes.len() + 1);
                let end = (at + usize::from(count % 8) + 1).min(bytes.len());
                match choice % 5 {
                    0 => {
                        bytes.drain(at..end);
                    }
                    1 => {
                        bytes.insert(at, value);
                    }
                    2 => {
                        bytes.splice(at..end, [value]);
                    }
                    3 => {
                        bytes.splice(at..at, JUNK[usize::from(value) % JUNK.len()].iter().copied());
                    }
                    _ => {
                        let copy = bytes[at..end].to_vec();
                        bytes.splice(at..at, copy);
                    }
                }
            }
            let file = parse(source(&bytes), &ParseOptions::default());
            let tree = file.cst.as_ref().expect("small mutation fits CST limits");
            assert_coverage(tree, &bytes);
            if let Some(first) = tree.token_at(0, Boundary::Right) {
                assert!(tree.parent(ElementId::Token(first)).is_some());
            }
            witness.bytes(&u32::try_from(bytes.len()).unwrap().to_le_bytes());
            witness.bytes(&bytes);
            for token in tree.tokens() {
                witness.bytes(&(token.kind as u16).to_le_bytes());
                witness.bytes(&token.span.start.to_le_bytes());
                witness.bytes(&token.span.end.to_le_bytes());
            }
            let error = match file.module() {
                Some(module) => resolve(module, &ResolveOptions::default()).err(),
                None => file.diagnostic,
            };
            if let Some(error) = error {
                witness.bytes(render::to_json(&error, &render::PlainSources).as_bytes());
            }
        }
        laylark_testkit::record_equal!(
            &format!("cst/mutations/{sample}"),
            &witness.0.to_le_bytes()
        )?;
    }
    Ok(())
}

struct Witness(u64);

impl Witness {
    fn bytes(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 = (self.0 ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
        }
    }
}
