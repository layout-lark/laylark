use super::Writer;
use crate::{GeomResult, RecordShape, RecordString, XyKind};

impl Writer<'_> {
    fn logical(&mut self, value: &RecordString) -> GeomResult<()> {
        let bytes = value.as_bytes();
        self.ctx.work(crate::meter::count(bytes.len()))?;
        if let Ok(text) = std::str::from_utf8(bytes)
            && !bytes.contains(&0)
        {
            self.put(r#"{"utf8":"#)?;
            self.string(text)?;
            self.put("}")
        } else {
            self.put(r#"{"bytes_hex":""#)?;
            const HEX: &[u8; 16] = b"0123456789abcdef";
            for &b in bytes {
                let pair = [HEX[usize::from(b >> 4)], HEX[usize::from(b & 15)]];
                self.put(std::str::from_utf8(&pair).expect("ASCII hex"))?;
            }
            self.put(r#""}"#)
        }
    }

    pub(super) fn record(&mut self, r: &RecordShape) -> GeomResult<()> {
        if let Some((content, f)) = r.text() {
            self.put(r#"{"pos":"#)?;
            self.point(&r.points()[0])?;
            self.put(r#","string":"#)?;
            self.logical(content)?;
            self.put(r#","presentation":"#)?;
            self.scalar(f.presentation)?;
            self.put(r#","pathtype":"#)?;
            self.scalar(f.pathtype.map(|t| t as u8))?;
            self.put(r#","width":"#)?;
            self.opt_num(&f.width)?;
            self.put(r#","reflect":"#)?;
            self.scalar(Some(f.reflect))?;
            self.put(r#","abs_mag":"#)?;
            self.scalar(Some(f.abs_mag))?;
            self.put(r#","abs_angle":"#)?;
            self.scalar(Some(f.abs_angle))?;
            self.put(r#","mag":"#)?;
            self.opt_num(&f.mag)?;
            self.put(r#","angle":"#)?;
            self.opt_num(&f.angle)?;
        } else {
            self.put(r#"{"pts":"#)?;
            self.points(r.points())?;
            if let Some(XyKind::Path(f)) = r.xy_kind() {
                self.path_fields(f)?;
            }
        }
        let common = r.fields();
        self.put(r#","elflags":"#)?;
        self.scalar(common.elflags())?;
        self.put(r#","plex":"#)?;
        self.scalar(common.plex())?;
        self.put(r#","props":"#)?;
        if let Some(props) = common.props() {
            self.put("[")?;
            for (i, (attr, value)) in props.as_slice().iter().enumerate() {
                self.comma(i)?;
                self.put("[")?;
                self.scalar(Some(attr))?;
                self.put(",")?;
                self.logical(value)?;
                self.put("]")?;
            }
            self.put("]")?;
        } else {
            self.put("null")?;
        }
        self.put("}")
    }
}
