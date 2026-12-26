use super::*;
use crate::traverse::{Cursor, Visit, page_candidate};
use laylark_record::{
    CompactElement, ElementData,
    graph::{VirtualSpan, d4_inverse, d4_matrix},
    prov::OriginKind,
};

fn is_standalone_gds(q: &Query<'_>) -> bool {
    let roots = q.record.graph.roots();
    !roots.is_empty() && roots.iter().all(|&r| q.node(r).is_ok_and(|n| n.external.is_some()))
}

fn child_display(
    q: &Query<'_>,
    filter: ObjectFilter,
    standalone_gds: bool,
    child: NodeId,
) -> CellDisplay {
    let is_ext = !standalone_gds && q.node(child).is_ok_and(|n| n.external.is_some());
    filter.child_mode(is_ext)
}

fn is_pin_ordinal(q: &Query<'_>, node: NodeId, ordinal: u64) -> bool {
    q.record
        .store
        .origins(node)
        .and_then(|(prov, _)| prov.origins(ordinal))
        .is_some_and(|e| matches!(e.kind, OriginKind::RenderPin { .. }))
}

fn is_text_element(e: &ExactElement<'_>) -> bool {
    matches!(e.data, ElementData::Compact(CompactElement::Text { .. }))
        || e.raw.as_ref().is_some_and(|r| r.kind == laylark_gds::record::RecordKind::Text)
}

fn window_inv_d4(w: &Window, orient: u8, offset: [i64; 2]) -> Window {
    let [a, b, c, d] = d4_matrix(d4_inverse(orient));
    let map = |p: &P| -> P {
        let dx = &p[0] - &Num::from(offset[0]);
        let dy = &p[1] - &Num::from(offset[1]);
        let x = &(&Num::from(i64::from(a)) * &dx) + &(&Num::from(i64::from(b)) * &dy);
        let y = &(&Num::from(i64::from(c)) * &dx) + &(&Num::from(i64::from(d)) * &dy);
        [x, y]
    };
    let p0 = map(&w.lo);
    let p1 = map(&w.hi);
    let [x0, y0] = p0;
    let [x1, y1] = p1;
    let (lo_x, hi_x) = if x0 <= x1 { (x0, x1) } else { (x1, x0) };
    let (lo_y, hi_y) = if y0 <= y1 { (y0, y1) } else { (y1, y0) };
    Window { lo: [lo_x, lo_y], hi: [hi_x, hi_y] }
}

fn node_has_layer(q: &Query<'_>, node: NodeId, layer: Layer) -> Result<bool> {
    let words = q.node(node)?.layer_words;
    if words.is_empty() {
        return Ok(true);
    }
    let Ok(i) = q.record.graph.layers().binary_search(&layer) else {
        return Ok(false);
    };
    Ok(words.get(i / 64).is_some_and(|word| word & (1 << (i % 64)) != 0))
}

impl Window {
    pub(super) fn outward(&self) -> Option<Bounds> {
        Some(Bounds {
            min: [self.lo[0].floor().to_i64()?, self.lo[1].floor().to_i64()?],
            max: [self.hi[0].ceil().to_i64()?, self.hi[1].ceil().to_i64()?],
        })
    }
}

struct LayerDedup {
    found: Vec<bool>,
    remaining: usize,
}

impl LayerDedup {
    fn new(count: usize) -> Result<Self> {
        let mut found = crate::buffer(count)?;
        found.resize(count, false);
        Ok(Self { found, remaining: count })
    }
    fn mark(&mut self, idx: usize) {
        if !self.found[idx] {
            self.found[idx] = true;
            self.remaining -= 1;
        }
    }
    fn any_in_words(&self, q: &Query<'_>, words: &[u64], layers: &[Layer]) -> bool {
        if self.remaining == 0 {
            return false;
        }
        if words.is_empty() {
            return true;
        }
        let graph_layers = q.record.graph.layers();
        for (li, &layer) in layers.iter().enumerate() {
            if self.found[li] {
                continue;
            }
            if let Ok(idx) = graph_layers.binary_search(&layer)
                && words.get(idx / 64).is_some_and(|w| w & (1 << (idx % 64)) != 0)
            {
                return true;
            }
        }
        false
    }
}

struct Frame<'a> {
    node: NodeId,
    window: Window,
    scale: Num,
    extent: Extent,
    cursor: Cursor,
    instances: Option<array::Instances<'a>>,
    frame_stopped: bool,
}

fn instance_area(extent: Extent, scale: &Num) -> Num {
    match extent {
        Extent::Known(b) => &Window::from(b).area() * &(scale * scale),
        _ => Num::ZERO,
    }
}

impl<'a> Frame<'a> {
    fn new(
        node: NodeId,
        window: Window,
        scale: Num,
        extent: Extent,
        frame_stopped: bool,
    ) -> Self {
        let cursor = Cursor::new(node, window.outward());
        Self { node, window, scale, extent, cursor, instances: None, frame_stopped }
    }
    fn instance(&self, layer: Layer, pending: Option<Need>) -> Hit {
        Hit {
            node: self.node,
            path: Vec::new(),
            layer,
            ordinal: None,
            kind: Kind::Inst,
            pending,
            area: instance_area(self.extent, &self.scale),
        }
    }
    fn visible(&self, q: &Query<'_>, path: &[Step], layer: Layer) -> Result<bool> {
        let words = q.node(self.node)?.layer_words;
        if !words.is_empty() {
            let Ok(i) = q.record.graph.layers().binary_search(&layer) else { return Ok(false) };
            if words.get(i / 64).is_none_or(|word| word & (1 << (i % 64)) == 0) {
                return Ok(false);
            }
        }
        q.record.store.visible(q.ticket.group, self.node, path, layer)
    }

    fn local(
        &self,
        q: &Query<'_>,
        path: &[Step],
        req: &mut Pick<'_>,
        out: &mut Picks<'_>,
        mut dedup: Option<&mut LayerDedup>,
        filter: ObjectFilter,
        standalone_gds: bool,
    ) -> Result<()> {
        let stopped = req.stopped(path.len()) || self.frame_stopped;
        if !stopped && !filter.shapes && !filter.text && !filter.pins {
            return Ok(());
        }
        if stopped && !self.frame_stopped && !filter.is_all()
            && let Some(d) = dedup.as_deref_mut()
        {
            return self.collect_stopped_layers(q, path, req, out, d, filter, standalone_gds);
        }
        for (li, &layer) in req.layers.iter().enumerate() {
            if let Some(d) = dedup.as_deref() {
                if d.remaining == 0 {
                    return Ok(());
                }
                if d.found[li] {
                    continue;
                }
            }
            consume(&mut req.work, 1)?;
            if !self.visible(q, path, layer)? {
                continue;
            }
            if stopped {
                if self.frame_stopped && dedup.is_some() {
                    return Ok(());
                }
                let hit_path = if dedup.is_some() { &[][..] } else { path };
                out.insert(self.instance(layer, None), hit_path, req.limit)?;
                if let Some(d) = dedup.as_deref_mut() {
                    d.mark(li);
                    continue;
                }
                break;
            }
            if q.node(self.node)?.counts[..5].iter().all(|&c| c == 0) {
                continue;
            }
            let segment = match q.segment(self.node) {
                Ok(s) => s,
                Err(Error::Need(n)) => {
                    if dedup.is_some() {
                        out.missing(n);
                    } else {
                        out.insert(self.instance(layer, Some(n)), path, req.limit)?;
                    }
                    continue;
                }
                Err(e) => return Err(e),
            };
            'pages: for (i, page) in segment.directory().iter().enumerate() {
                consume(&mut req.work, 1)?;
                if !page_candidate(page, self.window.outward(), Some(layer)) {
                    continue;
                }
                let opened = match q.page(self.node, segment, id(i)?, &mut req.work) {
                    Ok(opened) => opened,
                    Err(Error::Need(n)) => {
                        if dedup.is_some() {
                            out.missing(n);
                        } else {
                            out.insert(self.instance(layer, Some(n)), path, req.limit)?;
                        }
                        continue;
                    }
                    Err(e) => return Err(e),
                };
                for row in opened.page.elements() {
                    let row = row?;
                    if row.layer != Some(layer) {
                        continue;
                    }
                    let ordinal = q.record.graph.own_to_gds_ordinal(self.node, row.ordinal);
                    let raw_or_ext =
                        matches!(row.data, ElementData::Raw(_) | ElementData::External { .. });
                    let is_pin = if !filter.pins || !filter.shapes {
                        is_pin_ordinal(q, self.node, ordinal)
                    } else {
                        false
                    };
                    if (!filter.shapes || !filter.text || !filter.pins) && !raw_or_ext {
                        let is_text = matches!(
                            row.data,
                            ElementData::Compact(CompactElement::Text { .. })
                        );
                        if !filter.allows_element(is_text, is_pin) {
                            continue;
                        }
                    }
                    let element = match q.local(row, &mut req.work) {
                        Ok(value) => value,
                        Err(Error::Need(n)) => {
                            if dedup.is_some() {
                                out.missing(n);
                            } else {
                                out.insert(self.instance(layer, Some(n)), path, req.limit)?;
                            }
                            continue;
                        }
                        Err(e) => return Err(e),
                    };
                    if (!filter.shapes || !filter.text || !filter.pins)
                        && raw_or_ext
                        && !filter.allows_element(is_text_element(&element), is_pin)
                    {
                        continue;
                    }
                    if let Some((kind, area)) =
                        geometry::hit(q, element, &self.window, &self.scale, req)?
                    {
                        let hit_path = if dedup.is_some() { &[][..] } else { path };
                        out.insert(
                            Hit {
                                node: self.node,
                                path: Vec::new(),
                                layer,
                                ordinal: Some(ordinal),
                                kind,
                                pending: None,
                                area: &area * &(&self.scale * &self.scale),
                            },
                            hit_path,
                            req.limit,
                        )?;
                        if let Some(d) = dedup.as_deref_mut() {
                            d.mark(li);
                            break 'pages;
                        }
                    }
                }
            }
            if !q.record.graph.virtual_flattens(self.node).is_empty()
                && !dedup.as_deref().is_some_and(|d| d.found[li])
            {
                self.pick_virtual_spans(
                    q,
                    path,
                    req,
                    out,
                    layer,
                    li,
                    dedup.as_deref_mut(),
                    filter,
                )?;
            }
        }
        Ok(())
    }

    #[expect(clippy::too_many_arguments, reason = "filtered stopped-subtree layer collection")]
    fn collect_stopped_layers(
        &self,
        q: &Query<'_>,
        path: &[Step],
        req: &mut Pick<'_>,
        out: &mut Picks<'_>,
        dedup: &mut LayerDedup,
        filter: ObjectFilter,
        standalone_gds: bool,
    ) -> Result<()> {
        use std::collections::BTreeSet;
        let mut visited = BTreeSet::new();
        visited.insert(self.node);
        let mut worklist = vec![self.node];
        let elem_all = filter.shapes && filter.text && filter.pins;
        let elem_any = filter.shapes || filter.text || filter.pins;

        while let Some(cur) = worklist.pop() {
            if dedup.remaining == 0 {
                return Ok(());
            }
            consume(&mut req.work, 1)?;
            let cur_info = q.node(cur)?;
            if !dedup.any_in_words(q, cur_info.layer_words, req.layers) {
                continue;
            }
            if elem_any && cur_info.counts[..5].iter().any(|&c| c > 0) {
                match q.segment(cur) {
                    Ok(seg) => {
                        for (li, &layer) in req.layers.iter().enumerate() {
                            if dedup.found[li] {
                                continue;
                            }
                            if !self.visible(q, path, layer)? {
                                continue;
                            }
                            if elem_all {
                                if seg.directory().iter().any(|p| {
                                    p.uncullable
                                        || p.layer_bounds.iter().any(|b| b.layer == layer)
                                }) {
                                    out.insert(self.instance(layer, None), &[], req.limit)?;
                                    dedup.mark(li);
                                }
                                continue;
                            }
                            'pg: for (i, page) in seg.directory().iter().enumerate() {
                                consume(&mut req.work, 1)?;
                                if !page.uncullable
                                    && !page.layer_bounds.iter().any(|b| b.layer == layer)
                                {
                                    continue;
                                }
                                let opened = match q.page(cur, seg, id(i)?, &mut req.work) {
                                    Ok(o) => o,
                                    Err(Error::Need(n)) => {
                                        out.missing(n);
                                        continue;
                                    }
                                    Err(e) => return Err(e),
                                };
                                for row in opened.page.elements() {
                                    let row = row?;
                                    if row.layer != Some(layer) {
                                        continue;
                                    }
                                    let ordinal =
                                        q.record.graph.own_to_gds_ordinal(cur, row.ordinal);
                                    let is_pin = if !filter.pins || !filter.shapes {
                                        is_pin_ordinal(q, cur, ordinal)
                                    } else {
                                        false
                                    };
                                    let is_text = if matches!(
                                        row.data,
                                        ElementData::Raw(_) | ElementData::External { .. }
                                    ) {
                                        match q.local(row, &mut req.work) {
                                            Ok(el) => is_text_element(&el),
                                            Err(Error::Need(n)) => {
                                                out.missing(n);
                                                continue;
                                            }
                                            Err(e) => return Err(e),
                                        }
                                    } else {
                                        matches!(
                                            row.data,
                                            ElementData::Compact(CompactElement::Text { .. })
                                        )
                                    };
                                    if filter.allows_element(is_text, is_pin) {
                                        out.insert(self.instance(layer, None), &[], req.limit)?;
                                        dedup.mark(li);
                                        break 'pg;
                                    }
                                }
                            }
                        }
                    }
                    Err(Error::Need(n)) => out.missing(n),
                    Err(e) => return Err(e),
                }
            }
            if elem_any && !q.record.graph.virtual_flattens(cur).is_empty() && dedup.remaining > 0 {
                let max_v = q.record.graph.node_count().max(1);
                let mut vstack: Vec<(NodeId, Vec<&VirtualSpan>)> = vec![(cur, Vec::new())];
                while let Some((vowner, chain)) = vstack.pop() {
                    if dedup.remaining == 0 {
                        break;
                    }
                    for span in q.record.graph.virtual_flattens(vowner) {
                        consume(&mut req.work, 1)?;
                        let donor_info = q.node(span.donor)?;
                        if !dedup.any_in_words(q, donor_info.layer_words, req.layers) {
                            continue;
                        }
                        let mut next_chain = chain.clone();
                        next_chain.push(span);
                        match q.segment(span.donor) {
                            Ok(seg) => {
                                for (li, &layer) in req.layers.iter().enumerate() {
                                    if dedup.found[li] || !node_has_layer(q, span.donor, layer)? {
                                        continue;
                                    }
                                    if !self.visible(q, path, layer)? {
                                        continue;
                                    }
                                    'vpg: for (i, page) in seg.directory().iter().enumerate() {
                                        consume(&mut req.work, 1)?;
                                        if !page.uncullable
                                            && !page.layer_bounds.iter().any(|b| b.layer == layer)
                                        {
                                            continue;
                                        }
                                        let opened =
                                            match q.page(span.donor, seg, id(i)?, &mut req.work) {
                                                Ok(o) => o,
                                                Err(Error::Need(n)) => {
                                                    out.missing(n);
                                                    continue;
                                                }
                                                Err(e) => return Err(e),
                                            };
                                        for row in opened.page.elements() {
                                            let row = row?;
                                            if row.layer != Some(layer) {
                                                continue;
                                            }
                                            let donor_gds = q
                                                .record
                                                .graph
                                                .own_to_gds_ordinal(span.donor, row.ordinal);
                                            let mut mapped = donor_gds;
                                            let mut surviving = true;
                                            for sp in next_chain.iter().rev() {
                                                if let Some(off) =
                                                    sp.donor_ordinal_to_parent_offset(mapped)
                                                {
                                                    mapped = sp.first + off;
                                                } else {
                                                    surviving = false;
                                                    break;
                                                }
                                            }
                                            if !surviving {
                                                continue;
                                            }
                                            let is_pin = if !filter.pins || !filter.shapes {
                                                is_pin_ordinal(q, cur, mapped)
                                                    || is_pin_ordinal(q, span.donor, donor_gds)
                                            } else {
                                                false
                                            };
                                            let is_text = if matches!(
                                                row.data,
                                                ElementData::Raw(_) | ElementData::External { .. }
                                            ) {
                                                match q.local(row, &mut req.work) {
                                                    Ok(el) => is_text_element(&el),
                                                    Err(Error::Need(n)) => {
                                                        out.missing(n);
                                                        continue;
                                                    }
                                                    Err(e) => return Err(e),
                                                }
                                            } else {
                                                matches!(
                                                    row.data,
                                                    ElementData::Compact(
                                                        CompactElement::Text { .. }
                                                    )
                                                )
                                            };
                                            if filter.allows_element(is_text, is_pin) {
                                                out.insert(
                                                    self.instance(layer, None),
                                                    &[],
                                                    req.limit,
                                                )?;
                                                dedup.mark(li);
                                                break 'vpg;
                                            }
                                        }
                                    }
                                }
                            }
                            Err(Error::Need(n)) => out.missing(n),
                            Err(e) => return Err(e),
                        }
                        if !q.record.graph.virtual_flattens(span.donor).is_empty() {
                            if next_chain.len() > max_v {
                                return Err(Error::Protocol("virtual flatten cycle"));
                            }
                            vstack.push((span.donor, next_chain));
                        }
                    }
                }
            }
            // Only traverse child placements whose display mode is Full (never Hide or Frame).
            let mut push_edges = |edges: &[Placement]| {
                for edge in edges {
                    if !matches!(edge.elements, PlacementElements::Reference { .. }) {
                        continue;
                    }
                    if child_display(q, filter, standalone_gds, edge.child) == CellDisplay::Full
                        && visited.insert(edge.child)
                    {
                        worklist.push(edge.child);
                    }
                }
            };
            if let Some(edges) = q.record.graph.placements(cur) {
                push_edges(edges);
            }
            if let Some(ref_pages) = q.record.graph.reference_pages(cur) {
                for rp in ref_pages {
                    if let Some(edges) = q.record.store.companion(cur, rp.page) {
                        push_edges(edges);
                    } else {
                        out.missing(Need::Companion(cur, rp.page));
                    }
                }
            }
        }
        Ok(())
    }

    #[expect(clippy::too_many_arguments, reason = "virtual flatten pick traversal")]
    fn pick_virtual_spans<'s>(
        &self,
        q: &Query<'s>,
        path: &[Step],
        req: &mut Pick<'_>,
        out: &mut Picks<'_>,
        layer: Layer,
        li: usize,
        mut dedup: Option<&mut LayerDedup>,
        filter: ObjectFilter,
    ) -> Result<()> {
        let max_depth = q.record.graph.node_count().max(1);
        let mut stack: Vec<(NodeId, Window, Vec<&'s VirtualSpan>)> =
            vec![(self.node, self.window.clone(), Vec::new())];
        while let Some((owner, window, chain)) = stack.pop() {
            let spans = q.record.graph.virtual_flattens(owner);
            let mut next_children = Vec::new();
            for span in spans {
                consume(&mut req.work, 1)?;
                if !node_has_layer(q, span.donor, layer)? {
                    continue;
                }
                if let Extent::Known(b) = span.extent
                    && !window.overlaps(&Window::from(b))
                {
                    continue;
                }
                let donor_window = window_inv_d4(&window, span.orient, span.offset_dbu);
                let mut next_chain = chain.clone();
                next_chain.push(span);
                let segment = match q.segment(span.donor) {
                    Ok(s) => s,
                    Err(Error::Need(n)) => {
                        if dedup.is_some() {
                            out.missing(n);
                        } else {
                            out.insert(self.instance(layer, Some(n)), path, req.limit)?;
                        }
                        continue;
                    }
                    Err(e) => return Err(e),
                };
                for (i, page) in segment.directory().iter().enumerate() {
                    consume(&mut req.work, 1)?;
                    if !page_candidate(page, donor_window.outward(), Some(layer)) {
                        continue;
                    }
                    let opened = match q.page(span.donor, segment, id(i)?, &mut req.work) {
                        Ok(opened) => opened,
                        Err(Error::Need(n)) => {
                            if dedup.is_some() {
                                out.missing(n);
                            } else {
                                out.insert(self.instance(layer, Some(n)), path, req.limit)?;
                            }
                            continue;
                        }
                        Err(e) => return Err(e),
                    };
                    for row in opened.page.elements() {
                        let row = row?;
                        if row.layer != Some(layer) {
                            continue;
                        }
                        let mut mapped_ord =
                            q.record.graph.own_to_gds_ordinal(span.donor, row.ordinal);
                        let mut surviving = true;
                        for sp in next_chain.iter().rev() {
                            if let Some(off) = sp.donor_ordinal_to_parent_offset(mapped_ord) {
                                mapped_ord = sp.first + off;
                            } else {
                                surviving = false;
                                break;
                            }
                        }
                        if !surviving {
                            continue;
                        }
                        let raw_or_ext = matches!(
                            row.data,
                            ElementData::Raw(_) | ElementData::External { .. }
                        );
                        let is_pin = if !filter.pins || !filter.shapes {
                            is_pin_ordinal(q, self.node, mapped_ord)
                                || is_pin_ordinal(
                                    q,
                                    span.donor,
                                    q.record.graph.own_to_gds_ordinal(span.donor, row.ordinal),
                                )
                        } else {
                            false
                        };
                        if (!filter.shapes || !filter.text || !filter.pins) && !raw_or_ext {
                            let is_text = matches!(
                                row.data,
                                ElementData::Compact(CompactElement::Text { .. })
                            );
                            if !filter.allows_element(is_text, is_pin) {
                                continue;
                            }
                        }
                        let element = match q.local(row, &mut req.work) {
                            Ok(value) => value,
                            Err(Error::Need(n)) => {
                                if dedup.is_some() {
                                    out.missing(n);
                                } else {
                                    out.insert(self.instance(layer, Some(n)), path, req.limit)?;
                                }
                                continue;
                            }
                            Err(e) => return Err(e),
                        };
                        if (!filter.shapes || !filter.text || !filter.pins)
                            && raw_or_ext
                            && !filter.allows_element(is_text_element(&element), is_pin)
                        {
                            continue;
                        }
                        if let Some((kind, area)) =
                            geometry::hit(q, element, &donor_window, &self.scale, req)?
                        {
                            let hit_path = if dedup.is_some() { &[][..] } else { path };
                            out.insert(
                                Hit {
                                    node: self.node,
                                    path: Vec::new(),
                                    layer,
                                    ordinal: Some(mapped_ord),
                                    kind,
                                    pending: None,
                                    area: &area * &(&self.scale * &self.scale),
                                },
                                hit_path,
                                req.limit,
                            )?;
                            if let Some(d) = dedup.as_deref_mut() {
                                d.mark(li);
                                return Ok(());
                            }
                        }
                    }
                }
                if !q.record.graph.virtual_flattens(span.donor).is_empty() {
                    if next_chain.len() > max_depth {
                        return Err(Error::Protocol("virtual flatten cycle"));
                    }
                    next_children.push((span.donor, donor_window, next_chain));
                }
            }
            for child in next_children.into_iter().rev() {
                stack.push(child);
            }
        }
        Ok(())
    }

    fn next(
        &mut self,
        q: &Query<'a>,
        path: &[Step],
        req: &mut Pick<'_>,
        out: &mut Picks<'_>,
        proofs: &mut certify::Proofs<'a>,
        dedup: Option<&LayerDedup>,
        filter: ObjectFilter,
        standalone_gds: bool,
    ) -> Result<Option<(Step, Self)>> {
        loop {
            if let Some(rows) = &mut self.instances {
                if let Some(d) = dedup {
                    let child = q.node(rows.edge.child)?;
                    if !d.any_in_words(q, child.layer_words, req.layers) {
                        self.instances = None;
                        continue;
                    }
                }
                if let Some((mut step, window, scale)) =
                    rows.next(&self.window, &self.scale, &mut req.work)?
                {
                    step.owner = self.node;
                    let disp = child_display(q, filter, standalone_gds, step.child);
                    let frame_stopped = disp == CellDisplay::Frame;
                    // A stored box still ranks pending hits even when it
                    // cannot safely exclude an instance from traversal.
                    let extent = if req.stopped(path.len() + 1) || frame_stopped {
                        rows.extent
                    } else {
                        q.node(step.child)?.extent
                    };
                    return Ok(Some((
                        step,
                        Self::new(step.child, window, scale, extent, frame_stopped),
                    )));
                }
                self.instances = None;
            }
            let node = self.node;
            // Both cursor advances and per-layer recovery use the same allowance.
            let work = std::cell::Cell::from_mut(&mut req.work);
            let charge = || {
                work.set(work.get().checked_sub(1).ok_or(Error::Reduce)?);
                Ok(())
            };
            let edge = self.cursor.next(q.record.graph, q.record.store, charge, &mut |event| {
                if let Visit::MissingCompanion { page, .. } = event {
                    let need = Need::Companion(node, page);
                    out.missing(need);
                    for &layer in req.layers {
                        charge()?;
                        if q.record.store.visible(q.ticket.group, node, path, layer)? {
                            out.insert(
                                Hit {
                                    node,
                                    path: Vec::new(),
                                    layer,
                                    ordinal: None,
                                    kind: Kind::Inst,
                                    pending: Some(need),
                                    area: instance_area(self.extent, &self.scale),
                                },
                                path,
                                req.limit,
                            )?;
                            break;
                        }
                    }
                }
                Ok(())
            })?;
            let Some(edge) = edge else { return Ok(None) };
            let disp = child_display(q, filter, standalone_gds, edge.child);
            let child_level = u32::try_from(path.len() + 1).unwrap_or(u32::MAX);
            let action = resolve_cell_action(child_level, req.stop_depth, disp);
            if action == CellAction::Hide || (disp == CellDisplay::Frame && dedup.is_some()) {
                continue;
            }
            let safe = q.record.store.cull_safe(edge.child);
            if safe
                && let Extent::Known(b) = edge.extent
                && !self.window.overlaps(&Window::from(b))
            {
                continue;
            }
            let child = q.node(edge.child)?;
            if let Some(d) = dedup
                && !d.any_in_words(q, child.layer_words, req.layers)
            {
                continue;
            }
            let stopped = action == CellAction::Frame || (req.mode == Mode::Level && child_level > 0);
            let large = matches!(&edge.transform, PlacementTransform::Gds { array: Some(a), .. }
                if u64::from(a.columns) * u64::from(a.rows) > req.work);
            let extent = if safe
                && (!stopped || q.record.store.certified_subtree(edge.child))
                && child.extent != Extent::Unknown
            {
                child.extent
            } else if stopped || large {
                match proofs.extent(q, edge.child, &mut req.work) {
                    Err(Error::Need(n)) => {
                        out.missing(n);
                        for &layer in req.layers {
                            consume(&mut req.work, 1)?;
                            if self.visible(q, path, layer)? {
                                out.insert(self.instance(layer, Some(n)), path, req.limit)?;
                                break;
                            }
                        }
                        continue;
                    }
                    result => result?,
                }
            } else if child.counts[5..] == [0, 0] && matches!(child.extent, Extent::Known(_)) {
                // Unrestricted through picks need no subtree scratch.
                match certify::directory(q, edge.child, &mut req.work) {
                    Ok(Extent::Unknown) | Err(Error::Need(_)) => Extent::Unknown,
                    Ok(_) => child.extent,
                    Err(e) => return Err(e),
                }
            } else {
                Extent::Unknown
            };
            if extent == Extent::Empty && (stopped || large) {
                continue;
            }
            if extent == Extent::Unknown && (stopped || large) {
                return Err(Error::Unavailable("uncertified instance extent"));
            }
            self.instances = Some(array::Instances::new(edge, extent, &self.window)?);
        }
    }
}

pub(super) fn run<'a>(
    q: &Query<'a>,
    mut req: Pick<'_>,
    out: &mut Picks<'_>,
    dedup_layers: bool,
    filter: ObjectFilter,
) -> Result<()> {
    let standalone_gds = is_standalone_gds(q);
    let filter = filter.normalize_for_standalone_gds(standalone_gds);
    let depth = (u64::from(req.depth_limit()) + 1).min(size(q.record.graph.node_count())?);
    let _stack = q.budget.reserve(Class::Scratch, depth * 4096)?;
    let n = usize::try_from(depth).map_err(|_| Error::Capacity)?;
    let mut stack = crate::buffer(n)?;
    let mut path = crate::buffer(n)?;
    let mut proofs = certify::Proofs::default();
    let mut dedup = if dedup_layers { Some(LayerDedup::new(req.layers.len())?) } else { None };
    let mut root = Frame::new(req.root, req.window.into(), Num::ONE, q.node(req.root)?.extent, false);
    if resolve_cell_action(0, req.stop_depth, CellDisplay::Full) == CellAction::Frame {
        let extent = if q.record.store.certified_subtree(req.root) && root.extent != Extent::Unknown
        {
            Ok(root.extent)
        } else {
            proofs.extent(q, req.root, &mut req.work)
        };
        match extent {
            Ok(Extent::Known(bounds)) if root.window.overlaps(&Window::from(bounds)) => {
                root.extent = Extent::Known(bounds);
                root.local(q, &path, &mut req, out, dedup.as_mut(), filter, standalone_gds)?;
            }
            Ok(Extent::Unknown) => return Err(Error::Unavailable("uncertified instance extent")),
            Ok(Extent::Empty | Extent::Known(_)) => {}
            Err(Error::Need(n)) => out.missing(n),
            Err(e) => return Err(e),
        }
        return Ok(());
    }
    root.local(q, &path, &mut req, out, dedup.as_mut(), filter, standalone_gds)?;
    if dedup.as_ref().is_some_and(|d| d.remaining == 0) {
        return Ok(());
    }
    stack.push(root);
    while let Some(frame) = stack.last_mut() {
        if dedup.as_ref().is_some_and(|d| d.remaining == 0) {
            break;
        }
        let Some((step, next)) = frame.next(
            q,
            &path,
            &mut req,
            out,
            &mut proofs,
            dedup.as_ref(),
            filter,
            standalone_gds,
        )?
        else {
            stack.pop();
            path.pop();
            continue;
        };
        if stack.len() >= n {
            return Err(Error::Reduce);
        }
        if stack.iter().any(|c| c.node == step.child) {
            return Err(Error::Protocol("placement cycle"));
        }
        consume(&mut req.work, 1)?;
        path.push(step);
        next.local(q, &path, &mut req, out, dedup.as_mut(), filter, standalone_gds)?;
        if dedup.as_ref().is_some_and(|d| d.remaining == 0) {
            break;
        }
        if req.stopped(path.len()) || next.frame_stopped {
            path.pop();
        } else {
            stack.push(next);
        }
    }
    Ok(())
}
