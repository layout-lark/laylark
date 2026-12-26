use super::*;

impl<'a> Run<'_, '_, 'a> {
    pub(super) fn tick(&mut self, store: &dyn Store) -> Result<Progress<'a>> {
        charge(&mut self.left, 1)?;
        let key = self.report.key;
        let scope = self.report.scope;
        if let Some(part) = self.plan.parts.get(self.checked) {
            if let Some(p) = part.page() {
                charge(&mut self.left, 124)?;
                let mut data = [0; 124];
                data[..32].copy_from_slice(&self.digest.0);
                data[32..64].copy_from_slice(&p.segment.0);
                data[64..68].copy_from_slice(&p.node.to_le_bytes());
                data[68..72].copy_from_slice(&p.page.to_le_bytes());
                data[72..80].copy_from_slice(&p.offset[0].to_le_bytes());
                data[80..88].copy_from_slice(&p.offset[1].to_le_bytes());
                data[88..120].copy_from_slice(&p.page_hash.0);
                data[120..].copy_from_slice(&p.transform.matrix().map(|v| v.to_le_bytes()[0]));
                self.digest = Hash::of(&data);
                if let Part::Vectors(_, b) = part {
                    if b.begin.key.stamp != key.stamp
                        || b.grid != self.engine.session.viewport().grid
                    {
                        return Err(Error::Stale);
                    }
                    vectors::page_scope(p, b, scope.layer, scope.group)?;
                    // A decoded page also depends on display policy and seam evidence.
                    charge(&mut self.left, size(b.frames().len())?)?;
                    for frame in b.frames() {
                        charge(&mut self.left, size(frame.bytes().len())?)?;
                        charge(&mut self.left, 64)?;
                        data[..32].copy_from_slice(&self.digest.0);
                        // LLDB v1 has a fixed 8-byte prefix and two u64 stamp
                        // fields. Validate the binding before hashing local content.
                        let bytes = frame.bytes();
                        if bytes.get(8..16) != Some(key.stamp.revision.to_le_bytes().as_slice())
                            || bytes.get(16..24) != Some(key.stamp.view.to_le_bytes().as_slice())
                        {
                            return Err(Error::Stale);
                        }
                        data[32..64].copy_from_slice(&Hash::of(&bytes[24..]).0);
                        self.digest = Hash::of(&data[..64]);
                    }
                }
            } else {
                match part {
                    Part::Device(stamp, _) if *stamp != key.stamp => return Err(Error::Stale),
                    Part::Stamp { source, .. }
                        if (source.spec.revision, source.spec.view)
                            != (key.stamp.revision, key.stamp.view) =>
                    {
                        return Err(Error::Stale);
                    }
                    _ => {}
                }
                self.cacheable = false;
                if self.plan.preview.is_some() {
                    return Err(BAD);
                }
            }
            self.checked += 1;
            return Ok(Progress::Pending);
        }

        match self.engine.budget.pressure()? {
            Pressure::SerialLimit => return Err(Error::SerialLimit),
            Pressure::Reduce => return Err(Error::Reduce),
            Pressure::Fits => {}
        }
        if matches!(scope.target, Target::Tiles { .. }) {
            if self.origin[1] < scope.covered_box.max[1] {
                self.tile_step(store)?;
                return Ok(Progress::Pending);
            }
        } else if let Some(&part) = self.plan.parts.get(self.part) {
            if let Some(p) = part.page() {
                // Geometry stays structure-local. Multiple placements need
                // only one copy of a page in the regional vector set.
                charge(&mut self.left, size(self.part)?)?;
                let mut repeated = false;
                for other in self.plan.parts[..self.part].iter().filter_map(|v| v.page()) {
                    if other.node == p.node && other.segment != p.segment {
                        return Err(Error::Stale);
                    }
                    if (other.node, other.page) == (p.node, p.page) {
                        if other.page_hash != p.page_hash {
                            return Err(Error::Stale);
                        }
                        repeated = true;
                    }
                }
                if !repeated {
                    let tx = self.engine.session.transaction(key)?;
                    match part {
                        Part::Vectors(_, batch) => {
                            vectors::forward(tx, p, store, batch, &mut self.left)?
                        }
                        _ => {
                            input::decode(tx, p, store, self.plan.limits, &mut self.left)?;
                        }
                    }
                }
                self.part += 1;
                return Ok(Progress::Pending);
            }
            return Err(Error::Unsupported { ordinal: 0, reason: "device-only contribution" });
        }
        let tx = self.engine.session.transaction(key)?;
        tx.check_credit()?;
        let count = tx.count();
        charge(&mut self.left, count)?;
        let _check = self.engine.budget.reserve(Class::Transfer, 0)?;
        self.closed = true;
        let batch = self.engine.session.finish(key, End { count, complete: true })?;
        self.engine.cache.publish(&mut self.pending);
        self.report.complete = true;
        let quality = if scope.step > 1 || self.plan.preview.is_some() {
            Quality::Preview
        } else {
            Quality::Exact
        };
        Ok(Progress::Ready(Publication { batch, quality, stats: self.stats, report: self.report }))
    }

    fn tile_step(&mut self, store: &dyn Store) -> Result<()> {
        let spec = self.spec()?;
        let view = self.engine.session.viewport();
        let tx = self.engine.session.transaction(self.report.key)?;
        if self.raster.is_none() {
            if self.cacheable
                && self.plan.preview.is_none()
                && let Some(tile) = self.engine.cache.find(self.digest, view, spec)
            {
                stage(tx, tile, &mut self.left)?;
                self.stats.hits += 1;
                return self.next_tile(spec);
            }
            let mut r = Raster::new(self.engine.budget, spec, self.left)?;
            if let Some(map) = self.plan.preview {
                self.engine.cache.preview(self.digest, view, &mut r, map)?;
                self.part = self.plan.parts.len();
            }
            self.left = r.tile.work;
            self.raster = Some(r);
            return Ok(());
        }
        if let Some(&part) = self.plan.parts.get(self.part) {
            let r = self.raster.as_mut().ok_or(BAD)?;
            r.tile.work = self.left;
            let result = input::paint(r, view, part, store, self.plan.limits);
            self.left = r.tile.work;
            result?;
            self.part += 1;
            return Ok(());
        }
        let mut tile = self.raster.take().ok_or(BAD)?.finish()?;
        stage(tx, &mut tile, &mut self.left)?;
        if self.cacheable && self.plan.preview.is_none() {
            self.pending.insert(cache::Entry { digest: self.digest, view, tile });
        }
        self.next_tile(spec)
    }
}

fn stage(tx: &mut Transaction<'_>, tile: &mut Tile<'_>, left: &mut u64) -> Result<()> {
    tile.work = *left;
    let result = emit(tx, tile);
    *left = tile.work;
    result
}

fn emit(tx: &mut Transaction<'_>, tile: &mut Tile<'_>) -> Result<()> {
    for plane in transfer::PLANES {
        charge(&mut tile.work, 1)?;
        if tile.spec.has(plane)
            && let Some(frame) = tile.frame(plane)?
        {
            charge(&mut tile.work, size(frame.bytes().len())?)?;
            charge(&mut tile.work, tx.count())?;
            tx.stage(tx.count(), frame.block()?)?;
        }
    }
    Ok(())
}

impl CoverageProvider for Tile<'_> {
    fn cover(&mut self, tx: &mut Transaction<'_>) -> Result<()> {
        let s = self.spec;
        let q = tx.scope();
        let key = tx.key().stamp;
        if !std::ptr::eq(tx.budget(), self.budget)
            || (key.revision, key.view) != (s.revision, s.view)
            || s.layer != q.layer
            || s.group != q.group
            || s.step != q.step
            || q.target != (Target::Tiles { plane_mask: s.planes })
            || s.with_grid(tx.grid())? != s
            || (0..2).any(|i| {
                s.lo(i) != i128::from(q.covered_box.min[i])
                    || s.hi(i) != i128::from(q.covered_box.max[i])
            })
        {
            return Err(BAD);
        }
        emit(tx, self)
    }
}
