//! 解析 PostGIS 的 EWKB

pub type Point = (f64, f64);

const SRID_FLAG: u32 = 0x2000_0000;
const M_FLAG: u32 = 0x4000_0000;
const Z_FLAG: u32 = 0x8000_0000;
const MAX_DEPTH: u8 = 16;

#[derive(Default)]
pub struct Shape {
    pub srid: u32,
    pub points: Vec<Point>,
    pub lines: Vec<Vec<Point>>,
    /// 每個面的第一圈是外框，其餘是洞
    pub areas: Vec<Vec<Vec<Point>>>,
}

impl Shape {
    pub fn vertices(&self) -> impl Iterator<Item = &Point> {
        self.points.iter().chain(self.lines.iter().flatten()).chain(self.areas.iter().flatten().flatten())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    NotGeometry,
    Empty,
    Unsupported,
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
    little: bool,
}

struct Header {
    kind: u32,
    srid: Option<u32>,
    /// Z 與 M 佔的數值個數
    extra: usize,
}

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Result<[u8; N], Problem> {
        let part = self.bytes.get(self.at..self.at + N).ok_or(Problem::NotGeometry)?;
        self.at += N;
        part.try_into().map_err(|_| Problem::NotGeometry)
    }

    fn number(&mut self) -> Result<u32, Problem> {
        let raw = self.take()?;
        Ok(if self.little { u32::from_le_bytes(raw) } else { u32::from_be_bytes(raw) })
    }

    fn float(&mut self) -> Result<f64, Problem> {
        let raw = self.take()?;
        Ok(if self.little { f64::from_le_bytes(raw) } else { f64::from_be_bytes(raw) })
    }

    fn header(&mut self) -> Result<Header, Problem> {
        self.little = match self.take::<1>()?[0] {
            0 => false,
            1 => true,
            _ => return Err(Problem::NotGeometry),
        };
        let raw = self.number()?;
        let code = raw & !(SRID_FLAG | M_FLAG | Z_FLAG);
        // ISO 寫法用千位數表示 Z 與 M
        let (iso, kind) = (code / 1000, code % 1000);
        if iso > 3 || !(1..=17).contains(&kind) {
            return Err(Problem::NotGeometry);
        }
        let z = raw & Z_FLAG != 0 || iso == 1 || iso == 3;
        let m = raw & M_FLAG != 0 || iso == 2 || iso == 3;
        let srid = if raw & SRID_FLAG != 0 { Some(self.number()?) } else { None };
        Ok(Header { kind, srid, extra: usize::from(z) + usize::from(m) })
    }

    /// 空的點以 NaN 表示，回傳 None
    fn point(&mut self, extra: usize) -> Result<Option<Point>, Problem> {
        let (x, y) = (self.float()?, self.float()?);
        for _ in 0..extra {
            self.float()?;
        }
        Ok((x.is_finite() && y.is_finite()).then_some((x, y)))
    }

    fn path(&mut self, extra: usize) -> Result<Vec<Point>, Problem> {
        let mut out = Vec::new();
        for _ in 0..self.number()? {
            out.extend(self.point(extra)?);
        }
        Ok(out)
    }

    fn shape(&mut self, out: &mut Shape, depth: u8) -> Result<(), Problem> {
        if depth > MAX_DEPTH {
            return Err(Problem::Unsupported);
        }
        let Header { kind, srid, extra } = self.header()?;
        if depth == 0 {
            out.srid = srid.unwrap_or(0);
        }
        match kind {
            1 => out.points.extend(self.point(extra)?),
            2 => {
                let line = self.path(extra)?;
                if !line.is_empty() {
                    out.lines.push(line);
                }
            }
            3 => {
                let mut rings = Vec::new();
                for _ in 0..self.number()? {
                    rings.push(self.path(extra)?);
                }
                if rings.first().is_some_and(|ring| !ring.is_empty()) {
                    out.areas.push(rings);
                }
            }
            4..=7 => {
                for _ in 0..self.number()? {
                    self.shape(out, depth + 1)?;
                }
            }
            _ => return Err(Problem::Unsupported),
        }
        Ok(())
    }
}

fn decode(hex: &str) -> Option<Vec<u8>> {
    let (pairs, rest) = hex.as_bytes().as_chunks::<2>();
    if pairs.len() < 9 || !rest.is_empty() {
        return None;
    }
    let digit = |b: u8| (b as char).to_digit(16);
    pairs.iter().map(|[high, low]| Some((digit(*high)? * 16 + digit(*low)?) as u8)).collect()
}

pub fn parse(hex: &str) -> Result<Shape, Problem> {
    let bytes = decode(hex).ok_or(Problem::NotGeometry)?;
    let mut reader = Reader { bytes: &bytes, at: 0, little: true };
    let mut shape = Shape::default();
    reader.shape(&mut shape, 0)?;
    if reader.at != bytes.len() {
        return Err(Problem::NotGeometry);
    }
    if shape.vertices().next().is_none() { Err(Problem::Empty) } else { Ok(shape) }
}

/// 截斷的內容只看得到開頭
fn looks_like(text: &str, cut: bool) -> bool {
    if !cut {
        return !matches!(parse(text), Err(Problem::NotGeometry));
    }
    text.get(..18)
        .and_then(decode)
        .is_some_and(|bytes| Reader { bytes: &bytes, at: 0, little: true }.header().is_ok())
}

/// 看每一欄第一個有值的格子
pub fn geometry_columns<'a>(
    width: usize,
    rows: impl Iterator<Item = (&'a [Option<String>], &'a [usize])> + Clone,
) -> Vec<usize> {
    (0..width)
        .filter(|column| {
            rows.clone()
                .find_map(|(values, cut)| Some(looks_like(values.get(*column)?.as_ref()?, cut.contains(column))))
                .unwrap_or(false)
        })
        .collect()
}
