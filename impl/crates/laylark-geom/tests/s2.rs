#[path = "support/s2_workload.rs"]
mod s2_workload;

type Test = Result<(), Box<dyn std::error::Error>>;

fn workload(n: usize, fractional: bool) -> Test {
    let s2_workload::Output { bytes, summary, usage: u } = s2_workload::run(n, fractional)?;
    let label = format!("s2/{}-{n}", if fractional { "rational" } else { "integer" });
    laylark_testkit::record_equal!(&label, &bytes)?;
    laylark_testkit::record_equal!(&format!("{label}-summary"), summary.as_bytes())?;
    let usage = format!(
        "work={} events={} visits={} scratch={} bits={}\n",
        u.work, u.rect_events, u.tree_visits, u.peak_scratch_bytes, u.max_number_bits
    );
    laylark_testkit::record_equal!(&format!("{label}-usage"), usage.as_bytes())?;
    if let Some(expected) =
        laylark_testkit::try_read_text("impl/tools/difftest/drivers/geom/s2.expected")
    {
        assert!(expected.contains(&format!("{label}\n{summary}")));
    }
    Ok(())
}
#[test]
fn integer_10k() -> Test {
    workload(10_000, false)
}
#[test]
fn integer_100k() -> Test {
    workload(100_000, false)
}
#[test]
fn rational_10k() -> Test {
    workload(10_000, true)
}
#[test]
fn rational_100k() -> Test {
    workload(100_000, true)
}
