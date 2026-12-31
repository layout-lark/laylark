//! W15 produces immutable artifacts. W21 consumes the same byte pair online and offline.
mod checker;
mod diff;
mod host;
mod manifest;
mod paths;
mod reports;
mod sha256;
mod typed;
use crate::{
    config::{self, Actions},
    input::{DEFAULT_BYTES, Files},
    output::{ExitCode, Failure, Reply, Sink, quote},
};
pub(crate) use checker::{offline, policy, validate_top};
use laylark_eval::{Config, EvalError, GenerateOptions};
use laylark_evidence::{CheckReport, EvalReport, Object, Value};
pub(crate) use reports::report;
use std::path::Path;

pub(crate) const BUILD: &str = "\
build [FILE] [-o|--out FILE] [--out-dir DIR] [--check] [--force] [--spill-dir DIR | --no-spill]
Common options:
  -o, --out FILE         Write the output GDS to FILE
  --out-dir DIR          Write layout.gds and Appendix E reports into DIR
  --check                Run post-build connectivity and assertion checks
  --force                Overwrite existing output files
  --spill-dir DIR        Directory for temporary spill files when memory budget is exceeded
  --no-spill             Keep all evaluation pages and builders in RAM (disable disk spill)
Advanced / conformance options:
  --record FILE          Write a laylark-record/1 sidecar archive
  --production           Enforce production mode checks
  --cache | --no-cache   Enable or disable in-run cell caching (default: enabled)
  --verify-cache         Replay uncached vs cached evaluation and verify byte equality
  --top root:N           Select checker root index (requires --check)
  --cache-dir DIR        Checker cache directory (requires --check)
  --fail-on STATES       Comma-separated checker failure states (requires --check)
  --max-check-work N     Checker work ceiling (requires --check)";
pub(crate) const CHECK: &str = "check [FILE] [--deep] [--production] [--config FILE] [--allow-remote] [--allow-origin https://HOST] (load only unless --deep, no writes)";
pub(crate) const DELIVER: &str = "\
deliver [FILE] --out-dir DIR [--config FILE] [--check] [--force] [--spill-dir DIR | --no-spill]
Common options:
  --out-dir DIR          Destination directory for layout, reports and delivery manifests
  --config FILE          E.5 evaluation configuration JSON
  --check                Run post-build connectivity and assertion checks
  --force                Overwrite existing output files
  --spill-dir DIR        Directory for temporary spill files when memory budget is exceeded
  --no-spill             Keep all evaluation pages and builders in RAM (disable disk spill)
Advanced / conformance options:
  --production           Enforce production mode checks
  --public-root ID       Mark a mounted root public in the delivery manifest (repeatable)
  --private-root ID      Mark a mounted root private in the delivery manifest (repeatable)
  -o, --out FILE         Override output GDS file path
  --cache | --no-cache   Enable or disable in-run cell caching (default: enabled)
  --verify-cache         Replay uncached vs cached evaluation and verify byte equality
  --top root:N           Select checker root index (requires --check)
  --cache-dir DIR        Checker cache directory (requires --check)
  --fail-on STATES       Comma-separated checker failure states (requires --check)
  --max-check-work N     Checker work ceiling (requires --check)";
pub(crate) const ASSERT: &str = "assert GDS EVIDENCE [--top root:0] [--fail-on violation,unchecked] [--max-check-work N] [--out FILE] [--cache-dir DIR] [--force|--overwrite]";
pub(crate) const REPORT: &str = "report show FILE | report diff A B";

pub(crate) fn text<'a>(f: &'a Object, k: &str) -> Option<&'a str> {
    f.get(k)?.as_str()
}
pub(crate) fn array<'a>(f: &'a Object, k: &str) -> &'a [Value] {
    f.get(k).and_then(Value::as_array).unwrap_or_default()
}
fn field<'a>(v: &'a Value, k: &str) -> Result<&'a str, Failure> {
    v.get(k).and_then(Value::as_str).ok_or_else(|| Failure::usage(format!("missing {k}")))
}
pub(crate) fn limit(f: &Object, k: &str) -> Option<u64> {
    f.get("resource_limits")?.get(k)?.as_u64()
}
fn diagnostic(d: &laylark_diag::Diagnostic) -> Failure {
    let code = if d.kind == laylark_diag::Kind::ResourceAbort {
        ExitCode::ResourceAbort
    } else {
        ExitCode::Invalid
    };
    Failure::diagnostic(code, d, &laylark_diag::render::PlainSources)
}
pub(crate) fn failure(e: EvalError) -> Failure {
    match e {
        EvalError::Diagnostic(d) => diagnostic(&d),
        EvalError::NotImplemented(s) => Failure::unsupported(s),
        EvalError::Host(e) => Failure::usage(e.to_string()),
        other => Failure::usage(format!("{other:?}")),
    }
}
pub(crate) fn build(args: &[String], sink: &mut Sink<'_>) -> Result<Reply, Failure> {
    evaluate("build", args, sink)
}
pub(crate) fn check(args: &[String], sink: &mut Sink<'_>) -> Result<Reply, Failure> {
    evaluate("check", args, sink)
}
pub(crate) fn deliver(args: &[String], sink: &mut Sink<'_>) -> Result<Reply, Failure> {
    evaluate("deliver", args, sink)
}

pub(crate) fn eval_limits(f: &Object) -> laylark_eval::Limits {
    let mut l = laylark_eval::Limits::default();
    if let Some(n) = limit(f, "depth") {
        l.depth = u32::try_from(n).unwrap_or(u32::MAX);
    }
    l.steps = limit(f, "steps").unwrap_or(l.steps);
    l.memory_bytes =
        limit(f, "memory_bytes").or_else(|| limit(f, "memory")).unwrap_or(l.memory_bytes);
    l.number_bits = limit(f, "rational_bits").unwrap_or(l.number_bits);
    l
}

fn events(
    g: &laylark_eval::Generated,
    sink: &mut Sink<'_>,
    defer_unmodeled_conn: bool,
) -> Result<Reply, Failure> {
    let mut reply = effects_filtered(&g.evaluation, sink, defer_unmodeled_conn)?;
    if !sink.json {
        reply.line =
            format!("Evaluated {} roots in {} steps", g.roots.len(), g.evaluation.usage.steps);
    }
    Ok(reply)
}
fn effects(e: &laylark_eval::Evaluation, sink: &mut Sink<'_>) -> Result<Reply, Failure> {
    effects_filtered(e, sink, false)
}
fn effects_filtered(
    e: &laylark_eval::Evaluation,
    sink: &mut Sink<'_>,
    defer_unmodeled_conn: bool,
) -> Result<Reply, Failure> {
    for event in &e.events {
        match event {
            laylark_eval::Event::Print(s) => sink.progress(s)?,
            laylark_eval::Event::Warning(i) => {
                let warning = e
                    .warnings
                    .get(*i)
                    .ok_or_else(|| Failure::usage("invalid evaluation warning index"))?;
                if defer_unmodeled_conn
                    && warning.code
                        == laylark_diag::Code::Other(
                            laylark_diag::OtherCode::UNMODELED_CONNECTIVITY_LAYER,
                        )
                {
                    continue;
                }
                sink.diag(&diagnostic(warning))?;
            }
        }
    }
    Ok(sink.count("steps", e.usage.steps))
}

pub(crate) fn evaluate(
    command: &str,
    args: &[String],
    sink: &mut Sink<'_>,
) -> Result<Reply, Failure> {
    let (mut a, doc) = config::read(command, args)?;
    if matches!(doc.source, config::Source::Envelope(_)) {
        let convert = |err: std::io::Error| match err.downcast::<laylark_serve::EvaluationFailure>()
        {
            Ok(e) => failure(e.0),
            Err(e) => Failure::from(e),
        };
        let env = laylark_serve::envelope::WorkspaceEnvelope::parse(&doc.bytes).map_err(convert)?;
        let workspace = env.materialize(&a.envelope).map_err(convert)?;
        if !a.deep
            && let Ok(p) = laylark_evidence::PendingConfig::decode(
                env.eval_config().as_bytes(),
                Default::default(),
            )
            && p.assembly().fields().contains_key("entry_root")
        {
            let (cfg, _) = typed::request(
                p.assembly().fields(),
                |key| {
                    workspace
                        .resolve(key)
                        .ok_or_else(|| Failure::usage("unknown virtual directory"))
                },
                false,
            )?;
            let loaded = laylark_eval::load(workspace.host(), &cfg).map_err(failure)?;
            return effects(loaded.evaluation(), sink);
        }
        return events(&workspace.generate().map_err(convert)?, sink, false);
    }
    let f = &doc.fields;
    let is_deliver = command == "deliver";
    if is_deliver {
        manifest::preflight_deliver(&a, f)?;
    }
    let options = checker::Options::build(&mut a, f)?;
    let mut outputs = paths::Outputs::default();
    outputs.force = a.force;
    for name in &a.input_files {
        outputs.protect(name)?;
    }
    let effective_limits = eval_limits(f).effective();
    let spill_cfg = if a.no_spill || command == "check" {
        laylark_eval::SpillConfig::disabled()
    } else {
        let mut cfg = laylark_eval::SpillConfig::for_memory_budget(
            effective_limits.memory_bytes,
            a.spill_dir.as_deref().map(std::path::PathBuf::from),
        );
        if let Ok(v) = std::env::var("LAYLARK_SPILL_MAX_BYTES")
            && let Ok(n) = v.trim().parse::<u64>()
        {
            cfg.max_disk_bytes = n;
        }
        cfg
    };
    let inputs = host::Inputs::new(&doc, effective_limits.memory_bytes, spill_cfg.clone());
    // Load-only never evaluates the selected entry. A single-cell request
    // requires both locators and the seven-step generation pipeline.
    if command == "check" && !a.deep && f.contains_key("entry_root") {
        let request = typed::request(
            f,
            |path| inputs.grant(path).ok_or_else(|| Failure::usage("directory not authorized")),
            false,
        );
        if let Ok((cfg, _)) = request {
            let loaded = laylark_eval::load(&inputs, &cfg);
            inputs.finish(&mut outputs)?;
            return effects(loaded.map_err(failure)?.evaluation(), sink);
        }
        // An ungranted directory needs the exact W15 preflight pointer.
        let rejected = host::Inputs::new(
            &doc,
            effective_limits.memory_bytes,
            laylark_eval::SpillConfig::disabled(),
        );
        return laylark_eval::deliver_config(&rejected, &doc.bytes, &|s| rejected.grant(s))
            .map_err(failure)?
            .outcome
            .map_err(failure)
            .and_then(|_| Err(Failure::usage("inconsistent load request")));
    }
    if let Some(name) = &a.record {
        outputs.target(name)?;
    }
    if let Some(dir) = &a.dir {
        outputs.directory(dir)?;
    }
    if let Some(dir) = &a.spill_dir {
        outputs.exclusive_directory(dir)?;
    }
    let target = |leaf| a.dir.as_deref().map(|d| paths::child(d, leaf)).transpose();
    let layout = a.out.clone().or(target("layout.gds")?);
    let manifest = target("structure-manifest.json")?;
    let evidence = target("check-evidence.json")?;
    let report = target("eval-report.json")?;
    let pub_delivery = if is_deliver { target("delivery-manifest.public.json")? } else { None };
    let priv_delivery = if is_deliver { target("delivery-manifest.private.json")? } else { None };
    for name in [&layout, &manifest, &evidence, &report, &pub_delivery, &priv_delivery]
        .into_iter()
        .flatten()
    {
        outputs.target(name)?;
    }
    options.preflight(&mut outputs)?;
    outputs.protect_exclusive_declared_resolvable(&doc)?;
    let use_cache = !a.no_cache;
    let final_artifacts = if a.dir.is_some() || is_deliver || a.verify_cache {
        laylark_eval::ArtifactMask::ALL
    } else if a.check {
        laylark_eval::ArtifactMask::EVIDENCE_ONLY
    } else {
        laylark_eval::ArtifactMask::GDS_ONLY
    };
    let first_artifacts = if a.record.is_some() && !a.verify_cache {
        if a.dir.is_some() {
            laylark_eval::ArtifactMask::REPORT_ON_ERROR
        } else {
            laylark_eval::ArtifactMask::GDS_ONLY
        }
    } else {
        final_artifacts
    };
    let first_delivery = laylark_eval::DeliveryOptions {
        cache: if a.verify_cache { false } else { use_cache },
        artifacts: first_artifacts,
        skip_placements: true,
        allow_missing_netlists: false,
    };
    let need_stream = layout.is_some() || a.record.is_some() || a.verify_cache || a.check;
    let mut gds_stream = if need_stream {
        Some(match &layout {
            Some(path) => crate::publish::StagedStream::for_target(Path::new(path)),
            None => crate::publish::StagedStream::scratch(),
        })
    } else {
        None
    };
    let mut discard = std::io::sink();
    let result = {
        let writer: &mut dyn std::io::Write = match gds_stream.as_mut() {
            Some(stream) => stream,
            None => &mut discard,
        };
        if spill_cfg.is_enabled() {
            laylark_eval::deliver_config_spilled_to_with_options(
                &inputs,
                &doc.bytes,
                &|path| inputs.grant(path),
                spill_cfg.clone(),
                first_delivery,
                Some(writer),
            )
        } else {
            laylark_eval::deliver_config_to_with_options(
                &inputs,
                &doc.bytes,
                &|path| inputs.grant(path),
                first_delivery,
                Some(writer),
            )
        }
    };
    inputs.finish(&mut outputs)?;
    let mut d = result.map_err(failure)?;
    // A failure report is a write too. Check declared directories even if
    // evaluation ended before W15 asked for a single netlist grant.
    outputs.protect_declared(&doc)?;
    let mut staged_sidecar: Option<crate::publish::Staged> = None;
    if (a.record.is_some() || a.verify_cache)
        && let Ok(g) = &d.outcome
    {
        // Reuse exactly the grants and immutable bytes captured during validation.
        let (cfg, mut opts) = typed::request(f, inputs.captured()?, true)?;
        opts.cache = if a.verify_cache { true } else { use_cache };
        let reader = gds_stream.as_mut().expect("gds stream for replay").open_reader()?;
        let mut comparer = crate::publish::StreamComparer::new(reader);
        let replay = if let Some(record_path) = &a.record {
            let record_delivery = laylark_eval::DeliveryOptions {
                cache: opts.cache,
                artifacts: final_artifacts,
                skip_placements: true,
                allow_missing_netlists: false,
            };
            let rec = laylark_eval::record_spilled_light(
                &inputs,
                &cfg,
                &opts,
                spill_cfg.clone(),
                record_delivery,
                Some(&mut comparer),
            );
            match rec {
                Ok(r) => {
                    staged_sidecar = Some(crate::publish::Staged::from_stream(
                        record_path.into(),
                        outputs.force,
                        |w| {
                            r.write_sidecar_to(w)
                                .map_err(|e| Failure::usage(format!("sidecar stream failed: {e}")))
                        },
                    )?);
                    Ok(laylark_eval::ConfiguredDelivery {
                        outcome: Ok(r.generated),
                        manifest: r.manifest,
                        evidence: r.evidence,
                        report: r.report,
                    })
                }
                Err(e) => Err(e),
            }
        } else {
            let verify_delivery = laylark_eval::DeliveryOptions {
                cache: true,
                artifacts: final_artifacts,
                skip_placements: true,
                allow_missing_netlists: false,
            };
            if spill_cfg.is_enabled() {
                laylark_eval::deliver_spilled_to_with_options(
                    &inputs,
                    &cfg,
                    &opts,
                    spill_cfg.clone(),
                    verify_delivery,
                    &mut comparer,
                )
            } else {
                laylark_eval::deliver_to_with_options(
                    &inputs,
                    &cfg,
                    &opts,
                    verify_delivery,
                    &mut comparer,
                )
            }
        };
        inputs.finish(&mut outputs)?;
        let replay = replay.map_err(failure)?;
        let mismatch_msg = if a.record.is_some() {
            "recorded GDS differs from configured evaluation"
        } else {
            "cached evaluation differs from uncached evaluation"
        };
        let Ok(generated) = &replay.outcome else {
            return Err(Failure::usage(mismatch_msg));
        };
        let doc_mismatch =
            |a: Option<laylark_evidence::SchemaResult<laylark_evidence::Md5Digest>>,
             b: Option<laylark_evidence::SchemaResult<laylark_evidence::Md5Digest>>|
             -> bool {
                match (a, b) {
                    (Some(Ok(x)), Some(Ok(y))) => x != y,
                    (None, None) => false,
                    _ => true,
                }
            };
        let manifest_mismatch = a.verify_cache
            && doc_mismatch(
                d.manifest.as_ref().map(|doc| doc.md5()),
                replay.manifest.as_ref().map(|doc| doc.md5()),
            );
        let evidence_mismatch = a.verify_cache
            && doc_mismatch(
                d.evidence.as_ref().map(|doc| doc.md5()),
                replay.evidence.as_ref().map(|doc| doc.md5()),
            );
        let report_mismatch = a.verify_cache
            && doc_mismatch(
                d.report.as_ref().map(|doc| doc.md5()),
                replay.report.as_ref().map(|doc| doc.md5()),
            );
        let events_mismatch = a.verify_cache
            && (generated.evaluation.events != g.evaluation.events
                || generated.evaluation.warnings != g.evaluation.warnings);
        if !comparer.is_equal()?
            || generated.gds_md5 != g.gds_md5
            || generated.gds_length != g.gds_length
            || manifest_mismatch
            || evidence_mismatch
            || report_mismatch
            || events_mismatch
        {
            return Err(Failure::usage(mismatch_msg));
        }
        d = replay;
    }
    let eval = report
        .as_ref()
        .map(|_| {
            d.report
                .as_ref()
                .ok_or_else(|| Failure::usage("missing report"))
                .map(|doc| doc.encode())
        })
        .transpose()?;
    let mut items = Vec::new();
    if let (Some(name), Some(eval)) = (report.as_deref(), &eval) {
        items.push(paths::Artifact::Bytes(name, eval.as_slice()));
    }
    let generated = match d.outcome {
        Ok(g) => g,
        Err(e) => {
            // A partial E.5 scan cannot prove an existing report is safe to
            // replace. A fresh report can still explain the original error.
            if !doc.can_replace_report
                && let Some(path) = &report
            {
                crate::publish::check_no_replace(Path::new(path))?;
                outputs.force = false;
            }
            outputs.publish_artifacts(items, sink)?;
            return Err(failure(e));
        }
    };
    let defer_conn_warnings = a.check && options.has_tops();
    let reply = events(&generated, sink, defer_conn_warnings)?;
    let structure = manifest
        .as_ref()
        .map(|_| {
            d.manifest.ok_or_else(|| Failure::usage("missing manifest")).map(|doc| doc.encode())
        })
        .transpose()?;
    let evidence_doc = if a.check || evidence.is_some() || is_deliver {
        let doc = d.evidence.ok_or_else(|| Failure::usage("missing evidence"))?;
        if a.check {
            options.validate_roots(&doc)?;
            if defer_conn_warnings {
                options.emit_connectivity_warnings(&doc, sink)?;
            }
        }
        Some(doc)
    } else {
        None
    };
    let bytes = if evidence.is_some() || is_deliver {
        evidence_doc.as_ref().expect("evidence").encode()
    } else {
        Vec::new()
    };
    let delivery_manifests = if is_deliver {
        let gds_sha = match gds_stream.as_mut().expect("gds stream for deliver").open_reader()? {
            Some(reader) => sha256::sha256_reader(reader)?,
            None => sha256::sha256_hex(b""),
        };
        let struct_bytes =
            structure.as_deref().ok_or_else(|| Failure::usage("missing manifest"))?;
        let struct_sha = sha256::sha256_hex(struct_bytes);
        let ev_sha = sha256::sha256_hex(&bytes);
        let snap = inputs.snapshot_files()?;
        Some(manifest::build_delivery_manifests(
            &a,
            f,
            &snap,
            d.report.as_ref().ok_or_else(|| Failure::usage("missing report"))?,
            &generated.evaluation.active_overrides,
            &manifest::OutputDigests {
                gds_sha256: &gds_sha,
                gds_bytes: generated.gds_length,
                structure_manifest_sha256: &struct_sha,
                check_evidence_sha256: &ev_sha,
            },
        )?)
    } else {
        None
    };
    if let Some(staged) = staged_sidecar.take() {
        items.push(paths::Artifact::Staged(staged));
    }
    if let Some(path) = &layout {
        let staged = gds_stream.take().expect("gds stream for layout").into_staged(
            path.into(),
            generated.gds_md5,
            outputs.force,
        )?;
        items.push(paths::Artifact::Staged(staged));
    }
    if let (Some(path), Some(data)) = (&manifest, &structure) {
        items.push(paths::Artifact::Bytes(path, data.as_slice()));
    }
    if let (Some(path), true) = (&evidence, evidence.is_some()) {
        items.push(paths::Artifact::Bytes(path, bytes.as_slice()));
    }
    if let (Some((pub_bytes, priv_bytes)), Some(pub_path), Some(priv_path)) =
        (&delivery_manifests, &pub_delivery, &priv_delivery)
    {
        items.push(paths::Artifact::Bytes(pub_path, pub_bytes.as_slice()));
        items.push(paths::Artifact::Bytes(priv_path, priv_bytes.as_slice()));
    }
    outputs.publish_artifacts(items, sink)?;
    let gds_for_check = if a.check {
        // Release evaluation state before loading the GDS for offline checking.
        drop(generated);
        drop(structure);
        drop(staged_sidecar);
        drop(eval);
        if let Some(path) = &layout {
            std::fs::read(path)?
        } else {
            gds_stream.as_mut().expect("gds stream for check").read_all()?
        }
    } else {
        Vec::new()
    };
    drop(gds_stream);
    if a.check {
        let doc = evidence_doc.as_ref().expect("evidence");
        options.run_in_memory(&gds_for_check, doc, outputs, sink)
    } else {
        Ok(reply)
    }
}
