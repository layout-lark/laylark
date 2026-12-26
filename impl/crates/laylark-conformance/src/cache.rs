//! Compare cold E.5 deliveries with an independent typed, cache-enabled
//! recording. Replaying a previous routing must reject stale dependencies.
use super::{Json, audit::*};
use laylark_diag::VPath;
use laylark_eval::{Delivery, Recording, ReplayError, record, replay};
use laylark_host::Host;
use laylark_record::{Hash, sidecar::Sidecar};

pub(super) fn verify(
    host: &dyn Host,
    dir: &VPath,
    path: &VPath,
    raw: &[u8],
    d: &Delivery,
    want: &Json,
) -> Audit {
    let (cfg, options) = super::typed::request(path, raw)?;
    let mut hot = options.clone();
    hot.cache = true;
    if let Some(from) = want.opt("invalidate") {
        let prior_path = super::configured::manifest_path(dir, from.text()?)?;
        let prior_bytes =
            host.read(&prior_path).map_err(debug)?.ok_or("missing cache configuration")?;
        let (previous, mut previous_opts) = super::typed::request(&prior_path, &prior_bytes)?;
        previous_opts.cache = true;
        let old = record(host, &previous, &previous_opts).map_err(debug)?;
        if !matches!(replay(host, &cfg, &hot, &old), Err(ReplayError::Mismatch)) {
            return Err("stale recording was not rejected".into());
        }
    }
    if want.opt("waiver_change").is_some() && d.outcome.is_err() {
        return Err("waiver key comparison requires a successful delivery".into());
    }
    if let Ok(output) = &d.outcome {
        let expected_hits = want.at("hits")?;
        let check_hits = |hits| same("hits", &count(hits), expected_hits);
        let cold = record(host, &cfg, &options).map_err(debug)?;
        let run = replay(host, &cfg, &hot, &cold).map_err(debug)?;
        check_hits(run.generated.cache_hits)?;
        if let Some(change) = want.opt("waiver_change") {
            // Hold all other inputs fixed. A whole-recording replay refusal
            // alone says nothing about the recorded cell or its annotations.
            let mut previous = cfg.clone();
            let root = previous.roots.get_mut(change.name("root")?).ok_or("waiver caller")?;
            let slot = root.mounts.get_mut(change.name("slot")?).ok_or("waiver slot")?;
            let previous_target = change.name("previous")?;
            let current_target = std::mem::replace(slot, previous_target.into());
            let prior = record(host, &previous, &hot).map_err(debug)?;
            check_hits(prior.generated.cache_hits)?;
            if prior.generated.gds != run.generated.gds
                || prior.report.fields()["inputs"].get("sources")
                    != run.report.fields()["inputs"].get("sources")
            {
                return Err("waiver-only change affected GDS or loaded sources".into());
            }
            let structure = change.name("structure")?;
            let (old_key, before) = waiver_cell(&prior, structure, previous_target)?;
            let (new_key, after) = waiver_cell(&run, structure, &current_target)?;
            if current_target == previous_target || old_key == new_key || before != after {
                return Err(
                    "expected a new cell key with only the waiver target root changed".into()
                );
            }
        }
        if run.generated.gds != output.gds
            || Some(&run.evidence) != d.evidence.as_ref()
            || Some(&run.manifest) != d.manifest.as_ref()
        {
            return Err("cached output differs from E.5 delivery".into());
        }
    }
    Ok(())
}

// Read the actual cache key and packed annotation for the designated cell.
// Remove only the independently verified resolved root before comparing.
fn waiver_cell(recording: &Recording, name: &str, target: &str) -> Audit<(Hash, Json)> {
    let bytes = recording.sidecar.as_slice();
    let limit = bytes.len() as u64;
    let file = Sidecar::open(&bytes, limit).map_err(debug)?;
    let index = file.content_index(limit).map_err(debug)?.ok_or("missing index")?;
    let stored = file.load_graph(limit).map_err(debug)?;
    let graph = stored.graph();
    let mut matching = (0..u32::try_from(graph.node_count()).map_err(debug)?)
        .filter_map(|id| graph.node(id))
        .filter(|node| node.name == name.as_bytes());
    let node = matching.next().ok_or("missing waiver cell")?;
    if matching.next().is_some() {
        return Err("ambiguous waiver cell".into());
    }
    let key = node.cache_key.ok_or("missing waiver cell cache key")?;
    let annotations = node.annotations.ok_or("missing cell annotation")?;
    let mut data = parse(&index.packed_bytes(&file, annotations, limit).map_err(debug)?)?;
    let Json::Object(ref mut obj) = data else { return Err("cell annotation".into()) };
    let Some(Json::Array(rows)) = obj.get_mut("waivers") else {
        return Err("missing waivers".into());
    };
    let [Json::Object(waiver)] = rows.as_mut_slice() else {
        return Err("expected one waiver".into());
    };
    let Some(Json::Object(resolved)) = waiver.get_mut("resolved_target") else {
        return Err("unresolved waiver".into());
    };
    if resolved.remove("root") != Some(Json::String(target.into())) {
        return Err("wrong waiver target in cached annotation".into());
    }
    Ok((key, data))
}
