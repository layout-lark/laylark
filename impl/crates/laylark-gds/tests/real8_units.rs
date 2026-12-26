//! Ports the numeric cases from prototype/tests/test_ch10_gds.py (spec 10.2.5 and 10.2.6).

use laylark_gds::{
    GdsError, Result,
    real8::Real8,
    units::{Units, convert_dbu},
};
use laylark_num::Num;
use laylark_testkit::record_equal;

fn pow2(exponent: i32) -> Num {
    Num::from(2).pow(&Num::from(exponent), 512).expect("test power is in range")
}

fn ratio(n: i64, d: i64) -> Num {
    Num::ratio(n, d).expect("nonzero denominator")
}

fn real8(value: u64) -> [u8; 8] {
    value.to_be_bytes()
}

fn is_error<T>(value: Result<T>, want: &str) -> bool {
    matches!(value, Err(GdsError::Invalid { code, .. }) if code.id() == want)
}

#[test]
fn normalized_encodings() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let cases = [
        (Num::ZERO, 0),
        (Num::ONE, 0x4110_0000_0000_0000),
        (Num::from(-1), 0xc110_0000_0000_0000),
        (ratio(1, 2), 0x4080_0000_0000_0000),
        (ratio(3, 2), 0x4118_0000_0000_0000),
        (Num::from(90), 0x425a_0000_0000_0000),
        (Num::from(-90), 0xc25a_0000_0000_0000),
        (Num::from(16), 0x4210_0000_0000_0000),
        (pow2(-260), 0x0010_0000_0000_0000),
        (&Num::from((1_i64 << 56) - 1) * &pow2(196), 0x7fff_ffff_ffff_ffff),
    ];
    let mut output = Vec::new();
    for (value, raw) in cases {
        let exact = Real8::encode_exact(&value)?;
        assert_eq!(exact.bytes(), real8(raw), "{value}");
        assert_eq!(Real8::from_bytes(real8(raw))?.to_num()?, value);
        output.extend(exact.bytes());
    }
    for raw in [0x4100_0000_0000_0000, 0x8000_0000_0000_0000, 0x410f_ffff_ffff_ffff] {
        assert!(is_error(Real8::from_bytes(real8(raw)), "E10-4"));
    }
    for value in [ratio(1, 3), &Num::ONE + &pow2(-57), pow2(-261), pow2(252)] {
        assert!(is_error(Real8::encode_exact(&value), "E10-3"));
    }
    for exponent in 0u8..=127 {
        for mantissa in [0x0010_0000_0000_0000u64, 0x0085_cade_f0ff_eed1, 0x00ff_ffff_ffff_ffff] {
            for head in [exponent, exponent | 0x80] {
                let mut raw = mantissa.to_be_bytes();
                raw[0] = head;
                let exact = Real8::from_bytes(raw)?.to_num()?;
                let encoded = Real8::encode_exact(&exact)?.bytes();
                assert_eq!(encoded, raw);
                output.extend(encoded);
            }
        }
    }
    record_equal!("real8/exact.bin", &output)?;
    Ok(())
}

#[test]
fn units_round_up_down_and_carry() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let even = Num::from(1_i64 << 52);
    let step = pow2(-52);
    let lower_mid = &(&even + &ratio(1, 2)) * &step;
    let upper_mid = &(&even + &ratio(3, 2)) * &step;
    let carry = &Num::from(16) - &pow2(-53);
    let output_boundary = &pow2(252) - &pow2(195);
    let cases = [
        (lower_mid, 0x4110_0000_0000_0000),
        (upper_mid, 0x4110_0000_0000_0002),
        (carry, 0x4210_0000_0000_0000),
        (&Num::from(3) * &pow2(-262), 0x0010_0000_0000_0000),
        (&output_boundary - &pow2(194), 0x7fff_ffff_ffff_ffff),
        (ratio(1, 1000), 0x3e41_8937_4bc6_a7f0),
        (ratio(1, 1_000_000_000), 0x3944_b82f_a09b_5a53),
    ];
    let mut output = Vec::new();
    for (value, raw) in cases {
        let encoded = Real8::round_units(&value)?.bytes();
        assert_eq!(encoded, real8(raw), "{value}");
        output.extend(encoded);
    }
    for value in [Num::ZERO, Num::from(-1), pow2(-261), pow2(-262), output_boundary, pow2(252)] {
        assert!(is_error(Real8::round_units(&value), "E10-7"));
    }
    for value in [ratio(1, 1000), ratio(1, 200), ratio(1, 4), ratio(1, 1024), ratio(1, 3)] {
        let units = Units::from_dbu_um(&value)?;
        let (user, metres) = units.values()?;
        assert_eq!(Units::from_bytes(units.bytes())?, units);
        assert_eq!(Real8::encode_exact(&user)?.bytes(), units.bytes()[..8]);
        assert_eq!(Real8::encode_exact(&metres)?.bytes(), units.bytes()[8..]);
        output.extend(units.bytes());
    }
    assert!(is_error(Units::from_bytes([0; 16]), "E10-7"));
    record_equal!("real8/units.bin", &output)?;
    Ok(())
}

#[test]
fn dbu_recognition_and_conversion() -> Result<()> {
    let nm = ratio(1, 1000);
    for (denominator, second) in
        [(1000, 0x3944_b82f_a09b_5a53), (200, 0x3a15_798e_e230_8c3a), (4, 0x3b43_1bde_82d7_b635)]
    {
        let desired = ratio(1, denominator);
        let mut bytes = Units::from_dbu_um(&desired)?.bytes();
        assert_eq!(bytes[8..], real8(second));
        for delta in [-1i64, 0, 1] {
            bytes[8..].copy_from_slice(&real8(
                second.checked_add_signed(delta).expect("normal test encoding"),
            ));
            let source = Units::from_bytes(bytes)?;
            assert_eq!(source.identify_source_dbu_um(None, &nm)?, desired);
            assert_eq!(source.identify_source_dbu_um(Some(&desired), &nm)?, desired);
            assert!(is_error(source.identify_source_dbu_um(Some(&Num::ONE), &nm), "E12-6"));
        }
    }
    assert_eq!(convert_dbu(-17, &Num::from(5))?, -85);
    assert!(is_error(convert_dbu(1, &ratio(1, 2)), "E10-7"));
    assert!(is_error(convert_dbu(i32::MIN, &Num::from(2)), "E10-1"));
    Ok(())
}
