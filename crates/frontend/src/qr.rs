//! QR 碼（ISO 18004）：位元組模式、容錯等級 M、版本 1 到 20

const ECC_PER_BLOCK: [usize; 20] = [10, 16, 26, 18, 24, 16, 18, 22, 22, 26, 30, 22, 22, 24, 24, 28, 28, 26, 26, 26];
const BLOCKS: [usize; 20] = [1, 1, 1, 2, 2, 4, 4, 4, 5, 5, 5, 8, 9, 9, 10, 10, 11, 13, 14, 16];

pub struct Qr {
    pub size: usize,
    dark: Vec<bool>,
}

/// 扣掉定位圖案後，能放的位元組數
fn capacity(version: usize) -> usize {
    let mut bits = (16 * version + 128) * version + 64;
    if version >= 2 {
        let count = version / 7 + 2;
        bits -= (25 * count - 10) * count - 55;
    }
    if version >= 7 {
        bits -= 36;
    }
    bits / 8
}

fn data_capacity(version: usize) -> usize {
    capacity(version) - ECC_PER_BLOCK[version - 1] * BLOCKS[version - 1]
}

/// 版本 9 以前的長度欄位是 8 位元，之後是 16 位元
fn length_bits(version: usize) -> usize {
    if version < 10 { 8 } else { 16 }
}

fn data_codewords(data: &[u8], version: usize) -> Vec<u8> {
    let mut bits = Vec::new();
    let mut push = |value: usize, count: usize| bits.extend((0..count).rev().map(|i| value >> i & 1 == 1));
    push(0b0100, 4);
    push(data.len(), length_bits(version));
    for byte in data {
        push(usize::from(*byte), 8);
    }
    let total = data_capacity(version);
    bits.resize((bits.len() + 4).min(total * 8).next_multiple_of(8), false);
    let mut out = bits.chunks(8).map(|byte| byte.iter().fold(0, |acc, bit| acc << 1 | u8::from(*bit))).collect::<Vec<_>>();
    let filler = [0xec, 0x11].into_iter().cycle();
    out.extend(filler.take(total - out.len()));
    out
}

/// GF(256) 的乘法，多項式 0x11D
fn multiply(a: u8, b: u8) -> u8 {
    let mut out = 0u8;
    for i in (0..8).rev() {
        let carry = out >> 7;
        out = (out << 1) ^ (carry * 0x1d) ^ ((b >> i & 1) * a);
    }
    out
}

/// Reed–Solomon 的除式，省略最高次項
fn divisor(degree: usize) -> Vec<u8> {
    let mut out = vec![0; degree];
    out[degree - 1] = 1;
    let mut root = 1;
    for _ in 0..degree {
        for i in 0..degree {
            out[i] = multiply(out[i], root) ^ out.get(i + 1).copied().unwrap_or(0);
        }
        root = multiply(root, 2);
    }
    out
}

fn remainder(data: &[u8], divisor: &[u8]) -> Vec<u8> {
    let mut out = vec![0; divisor.len()];
    for byte in data {
        let factor = byte ^ out[0];
        out.rotate_left(1);
        if let Some(last) = out.last_mut() {
            *last = 0;
        }
        for (slot, coefficient) in out.iter_mut().zip(divisor) {
            *slot ^= multiply(*coefficient, factor);
        }
    }
    out
}

/// 切成區塊、各自加上容錯碼，再交錯排列
fn interleave(data: &[u8], version: usize) -> Vec<u8> {
    let (count, ecc) = (BLOCKS[version - 1], ECC_PER_BLOCK[version - 1]);
    let short = data.len() / count;
    let long_blocks = data.len() % count;
    let divisor = divisor(ecc);
    let mut rest = data;
    let blocks = (0..count)
        .map(|i| {
            let (block, after) = rest.split_at(short + usize::from(i >= count - long_blocks));
            rest = after;
            (block, remainder(block, &divisor))
        })
        .collect::<Vec<_>>();
    let mut out = Vec::with_capacity(capacity(version));
    for i in 0..=short {
        out.extend(blocks.iter().filter_map(|(block, _)| block.get(i)));
    }
    for i in 0..ecc {
        out.extend(blocks.iter().map(|(_, ecc)| ecc[i]));
    }
    out
}

fn bch(value: u32, degree: u32, polynomial: u32) -> u32 {
    let mut rest = value;
    for _ in 0..degree {
        rest = (rest << 1) ^ ((rest >> (degree - 1)) * polynomial);
    }
    value << degree | rest
}

struct Canvas {
    size: usize,
    dark: Vec<bool>,
    /// 定位、時序與格式圖案，不放資料也不套遮罩
    fixed: Vec<bool>,
}

impl Canvas {
    fn new(version: usize) -> Self {
        let size = version * 4 + 17;
        let mut canvas = Self { size, dark: vec![false; size * size], fixed: vec![false; size * size] };
        for i in 0..size {
            canvas.fix(6, i, i % 2 == 0);
            canvas.fix(i, 6, i % 2 == 0);
        }
        for (x, y) in [(3, 3), (size - 4, 3), (3, size - 4)] {
            canvas.rings(x, y, 4, |ring| ring != 2 && ring != 4);
        }
        let centers = alignment(version);
        let last = centers.len().saturating_sub(1);
        for (i, x) in centers.iter().enumerate() {
            for (j, y) in centers.iter().enumerate() {
                if !matches!((i, j), (0, 0)) && (i, j) != (0, last) && (i, j) != (last, 0) {
                    canvas.rings(*x, *y, 2, |ring| ring != 1);
                }
            }
        }
        if version >= 7 {
            let bits = bch(version as u32, 12, 0x1f25);
            for i in 0..18 {
                let (a, b) = (size - 11 + i % 3, i / 3);
                canvas.fix(a, b, bits >> i & 1 == 1);
                canvas.fix(b, a, bits >> i & 1 == 1);
            }
        }
        canvas.format(0);
        canvas
    }

    fn fix(&mut self, x: usize, y: usize, dark: bool) {
        self.dark[y * self.size + x] = dark;
        self.fixed[y * self.size + x] = true;
    }

    /// 以一點為中心的同心方框；超出邊界的不畫
    fn rings(&mut self, x: usize, y: usize, reach: usize, dark: impl Fn(usize) -> bool) {
        for row in y.saturating_sub(reach)..=(y + reach).min(self.size - 1) {
            for column in x.saturating_sub(reach)..=(x + reach).min(self.size - 1) {
                self.fix(column, row, dark(column.abs_diff(x).max(row.abs_diff(y))));
            }
        }
    }

    /// 容錯等級與遮罩編號，寫兩份
    fn format(&mut self, mask: u32) {
        let bits = bch(mask, 10, 0x537) ^ 0x5412;
        let size = self.size;
        for i in 0..15 {
            let dark = bits >> i & 1 == 1;
            match i {
                0..=5 => self.fix(8, i, dark),
                6 | 7 => self.fix(8, i + 1, dark),
                8 => self.fix(7, 8, dark),
                _ => self.fix(14 - i, 8, dark),
            }
            if i < 8 {
                self.fix(size - 1 - i, 8, dark);
            } else {
                self.fix(8, size - 15 + i, dark);
            }
        }
        self.fix(8, size - 8, true);
    }

    /// 由右下角往上，兩欄一組蛇行放入
    fn place(&mut self, codewords: &[u8]) {
        let mut bits = codewords.iter().flat_map(|byte| (0..8).rev().map(move |i| byte >> i & 1 == 1));
        let columns = (0..self.size).rev().filter(|x| *x != 6).collect::<Vec<_>>();
        for (pair, x) in columns.chunks(2).enumerate() {
            for step in 0..self.size {
                let y = if pair % 2 == 0 { self.size - 1 - step } else { step };
                for x in x {
                    let at = y * self.size + x;
                    if !self.fixed[at] {
                        self.dark[at] = bits.next().unwrap_or(false);
                    }
                }
            }
        }
    }

    fn masked(&self, mask: u32) -> Self {
        let mut out = Self { size: self.size, dark: self.dark.clone(), fixed: self.fixed.clone() };
        for y in 0..self.size {
            for x in 0..self.size {
                let flip = match mask {
                    0 => (x + y) % 2 == 0,
                    1 => y % 2 == 0,
                    2 => x % 3 == 0,
                    3 => (x + y) % 3 == 0,
                    4 => (x / 3 + y / 2) % 2 == 0,
                    5 => x * y % 2 + x * y % 3 == 0,
                    6 => (x * y % 2 + x * y % 3) % 2 == 0,
                    _ => ((x + y) % 2 + x * y % 3) % 2 == 0,
                };
                let at = y * self.size + x;
                out.dark[at] ^= flip && !self.fixed[at];
            }
        }
        out.format(mask);
        out
    }

    /// 規格的扣分規則，分數低的遮罩比較好掃
    fn penalty(&self) -> usize {
        const FINDER: [bool; 11] = [true, false, true, true, true, false, true, false, false, false, false];
        let at = |x: usize, y: usize| self.dark[y * self.size + x];
        let mut score = 0;
        for line in 0..self.size {
            for across in [true, false] {
                let line = (0..self.size).map(|i| if across { at(i, line) } else { at(line, i) }).collect::<Vec<_>>();
                let runs = line.chunk_by(|a, b| a == b).map(<[bool]>::len).filter(|run| *run >= 5);
                score += runs.map(|run| run - 2).sum::<usize>();
                let finder = |part: &&[bool]| **part == FINDER || part.iter().rev().eq(FINDER.iter());
                score += 40 * line.windows(FINDER.len()).filter(finder).count();
            }
        }
        for y in 1..self.size {
            for x in 1..self.size {
                let same = [at(x - 1, y), at(x, y - 1), at(x - 1, y - 1)].iter().all(|dark| *dark == at(x, y));
                score += 3 * usize::from(same);
            }
        }
        let dark = self.dark.iter().filter(|dark| **dark).count();
        score + 10 * ((dark * 20).abs_diff(self.dark.len() * 10) / self.dark.len())
    }
}

/// 對齊圖案中心的座標
fn alignment(version: usize) -> Vec<usize> {
    if version == 1 {
        return Vec::new();
    }
    let count = version / 7 + 2;
    let step = (version * 8 + count * 3 + 5) / (count * 4 - 4) * 2;
    let last = version * 4 + 10;
    let mut out = (0..count - 1).map(|i| last - i * step).collect::<Vec<_>>();
    out.push(6);
    out.reverse();
    out
}

impl Qr {
    /// 內容太長時回 None
    pub fn new(text: &str) -> Option<Self> {
        let data = text.as_bytes();
        let fits = |version: &usize| 4 + length_bits(*version) + data.len() * 8 <= data_capacity(*version) * 8;
        let version = (1..=BLOCKS.len()).find(fits)?;
        let mut canvas = Canvas::new(version);
        canvas.place(&interleave(&data_codewords(data, version), version));
        let best = (0..8).map(|mask| canvas.masked(mask)).min_by_key(Canvas::penalty)?;
        Some(Self { size: best.size, dark: best.dark })
    }

    /// 所有黑格的 SVG 路徑，同一列相鄰的合併
    pub fn path(&self) -> String {
        let mut out = String::new();
        for (y, row) in self.dark.chunks(self.size).enumerate() {
            let mut x = 0;
            for run in row.chunk_by(|a, b| a == b) {
                if run[0] {
                    out.push_str(&format!("M{x} {y}h{0}v1h-{0}z", run.len()));
                }
                x += run.len();
            }
        }
        out
    }
}
