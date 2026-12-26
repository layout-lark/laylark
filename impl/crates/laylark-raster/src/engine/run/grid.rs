use super::*;

pub(super) fn validate(s: Scope) -> Result<()> {
    let b = s.covered_box;
    if s.step == 0
        || (0..2).any(|i| {
            b.max[i] <= b.min[i]
                || !b.max[i].abs_diff(b.min[i]).is_multiple_of(u64::from(s.step))
                || i32::try_from(b.min[i]).is_err()
        })
    {
        return Err(BAD);
    }
    Ok(())
}

pub(super) fn candidate(s: Scope, steps: &[u32], after: u32) -> Result<Option<u32>> {
    if steps.is_empty() {
        return Ok(None);
    }
    Ok(steps.iter().copied().find(|&step| step > after && validate(Scope { step, ..s }).is_ok()))
}

impl Run<'_, '_, '_> {
    pub(super) fn spec(&self) -> Result<Spec> {
        let s = self.report.scope;
        let Target::Tiles { plane_mask } = s.target else { return Err(BAD) };
        let stamp = self.report.key.stamp;
        let coord = |i: usize| i32::try_from(self.origin[i]).map_err(|_| Error::Reduce);
        let len = |i: usize| {
            let remaining = self.origin[i].abs_diff(s.covered_box.max[i]) / u64::from(s.step);
            u16::try_from(remaining.min(u64::from(self.plan.tile_samples[i])))
                .map_err(|_| Error::Reduce)
        };
        Spec {
            revision: stamp.revision,
            view: stamp.view,
            layer: s.layer,
            group: s.group,
            origin: [coord(0)?, coord(1)?],
            width: len(0)?,
            height: len(1)?,
            step: s.step,
            planes: plane_mask,
            k: 1,
            cross_width: 1,
        }
        .with_grid(self.engine.session.viewport().grid)
    }
    pub(super) fn next_tile(&mut self, s: Spec) -> Result<()> {
        self.stats.tiles += 1;
        self.part = 0;
        let b = self.report.scope.covered_box;
        self.origin[0] = i64::try_from(s.hi(0)).map_err(|_| Error::Reduce)?;
        if self.origin[0] == b.max[0] {
            self.origin[0] = b.min[0];
            self.origin[1] = i64::try_from(s.hi(1)).map_err(|_| Error::Reduce)?;
        }
        Ok(())
    }
}
