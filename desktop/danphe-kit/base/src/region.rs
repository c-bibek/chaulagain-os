// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A set of whole pixels, kept as y-x banded rectangles: sorted by top,
//! then left; rectangles in a band share top and bottom and never touch;
//! vertically adjacent bands with the same spans are merged. The form is
//! canonical, so equal pixel sets compare equal and iterate the same
//! rectangles.

use std::fmt;
use std::ops::{Add, AddAssign, BitAnd, BitAndAssign, BitOr, BitOrAssign, BitXor, BitXorAssign, Sub, SubAssign};

use crate::geometry::{Point, Rect};

#[derive(Clone, Debug, Default)]
pub struct Region {
    rects: Vec<Rect>,
    bounds: Rect,
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum Op {
    Union,
    Intersect,
    Subtract,
    Xor,
}

impl Op {
    fn keeps(self, in_a: bool, in_b: bool) -> bool {
        match self {
            Op::Union => in_a || in_b,
            Op::Intersect => in_a && in_b,
            Op::Subtract => in_a && !in_b,
            Op::Xor => in_a != in_b,
        }
    }
}

// The end of the band starting at `begin`.
fn band_end(rects: &[Rect], begin: usize) -> usize {
    let mut end = begin + 1;
    while end < rects.len() && rects[end].y() == rects[begin].y() {
        end += 1;
    }
    end
}

// Combines two bands' sorted, non-touching spans; `spans` gets left and
// right edges in pairs, touching results merged.
fn combine_spans(a: &[Rect], b: &[Rect], op: Op, spans: &mut Vec<i32>) {
    spans.clear();
    let (mut ia, mut ib) = (0, 0);
    let (mut in_a, mut in_b, mut inside) = (false, false, false);
    let mut start = 0;
    while ia < a.len() || ib < b.len() {
        let edge_a = a.get(ia).map(|r| if in_a { r.right() } else { r.x() });
        let edge_b = b.get(ib).map(|r| if in_b { r.right() } else { r.x() });
        let x = edge_a.unwrap_or(i32::MAX).min(edge_b.unwrap_or(i32::MAX));
        if edge_a == Some(x) {
            in_a = !in_a;
            if !in_a {
                ia += 1;
            }
        }
        if edge_b == Some(x) {
            in_b = !in_b;
            if !in_b {
                ib += 1;
            }
        }
        let now = op.keeps(in_a, in_b);
        if now == inside {
            continue;
        }
        if now {
            start = x;
        } else {
            spans.push(start);
            spans.push(x);
        }
        inside = now;
    }
}

// Appends a band, or grows the previous band down when it ends at `top`
// with the same spans.
fn append_band(rects: &mut Vec<Rect>, previous_band: &mut usize, top: i32, bottom: i32, spans: &[i32]) {
    if spans.is_empty() {
        return;
    }
    let count = spans.len() / 2;
    if *previous_band < rects.len() && rects[*previous_band].bottom() == top && rects.len() - *previous_band == count {
        let same = (0..count).all(|i| {
            let rect = &rects[*previous_band + i];
            rect.x() == spans[2 * i] && rect.right() == spans[2 * i + 1]
        });
        if same {
            for rect in &mut rects[*previous_band..] {
                rect.set_bottom(bottom);
            }
            return;
        }
    }
    *previous_band = rects.len();
    for pair in spans.chunks(2) {
        rects.push(Rect::from_edges(pair[0], top, pair[1], bottom));
    }
}

impl Region {
    pub fn new() -> Region {
        Region::default()
    }

    /// Empty when `rect` is.
    pub fn from_rect(rect: Rect) -> Region {
        if rect.is_empty() {
            return Region::default();
        }
        Region { rects: vec![rect], bounds: rect }
    }

    /// The union of `rects`; empty ones are skipped.
    pub fn from_rects(rects: &[Rect]) -> Region {
        match rects.len() {
            0 => Region::default(),
            1 => Region::from_rect(rects[0]),
            n => {
                let (first, second) = rects.split_at(n / 2);
                Region::from_rects(first).united(&Region::from_rects(second))
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.rects.is_empty()
    }

    pub fn bounding_rect(&self) -> Rect {
        self.bounds
    }

    pub fn rect_count(&self) -> usize {
        self.rects.len()
    }

    pub fn rects(&self) -> &[Rect] {
        &self.rects
    }

    pub fn iter(&self) -> std::slice::Iter<'_, Rect> {
        self.rects.iter()
    }

    /// True when the pixel at `point` is in the region.
    pub fn contains_point(&self, point: Point) -> bool {
        if !self.bounds.contains_point(point) {
            return false;
        }
        for rect in &self.rects {
            if rect.y() > point.y {
                break;
            }
            if rect.contains_point(point) {
                return true;
            }
        }
        false
    }

    /// True when every pixel of a non-empty `rect` is in the region.
    pub fn contains(&self, rect: &Rect) -> bool {
        if rect.is_empty() || !self.bounds.contains(rect) {
            return false;
        }
        if self.rects.len() == 1 {
            return true;
        }
        Region::from_rect(*rect).subtracted(self).is_empty()
    }

    /// True when they share a pixel.
    pub fn intersects_rect(&self, rect: &Rect) -> bool {
        if !self.bounds.intersects(rect) {
            return false;
        }
        for r in &self.rects {
            if r.y() >= rect.bottom() {
                break;
            }
            if r.intersects(rect) {
                return true;
            }
        }
        false
    }

    pub fn intersects(&self, region: &Region) -> bool {
        if !self.bounds.intersects(&region.bounds) {
            return false;
        }
        if region.rects.len() == 1 {
            return self.intersects_rect(&region.rects[0]);
        }
        if self.rects.len() == 1 {
            return region.intersects_rect(&self.rects[0]);
        }
        !self.intersected(region).is_empty()
    }

    pub fn united(&self, region: &Region) -> Region {
        Region::combine(self, region, Op::Union)
    }

    pub fn intersected(&self, region: &Region) -> Region {
        Region::combine(self, region, Op::Intersect)
    }

    pub fn subtracted(&self, region: &Region) -> Region {
        Region::combine(self, region, Op::Subtract)
    }

    pub fn xored(&self, region: &Region) -> Region {
        Region::combine(self, region, Op::Xor)
    }

    fn combine(a: &Region, b: &Region, op: Op) -> Region {
        match op {
            Op::Union => {
                if b.is_empty() || (a.rects.len() == 1 && a.bounds.contains(&b.bounds)) {
                    return a.clone();
                }
                if a.is_empty() || (b.rects.len() == 1 && b.bounds.contains(&a.bounds)) {
                    return b.clone();
                }
            }
            Op::Intersect => {
                if !a.bounds.intersects(&b.bounds) {
                    return Region::default();
                }
                if a.rects.len() == 1 && b.rects.len() == 1 {
                    return Region::from_rect(a.bounds.intersected(&b.bounds));
                }
                if a.rects.len() == 1 && a.bounds.contains(&b.bounds) {
                    return b.clone();
                }
                if b.rects.len() == 1 && b.bounds.contains(&a.bounds) {
                    return a.clone();
                }
            }
            Op::Subtract => {
                if !a.bounds.intersects(&b.bounds) {
                    return a.clone();
                }
                if b.rects.len() == 1 && b.bounds.contains(&a.bounds) {
                    return Region::default();
                }
            }
            Op::Xor => {
                if a.is_empty() {
                    return b.clone();
                }
                if b.is_empty() {
                    return a.clone();
                }
            }
        }

        let (ra, rb) = (&a.rects, &b.rects);
        let mut result = Region { rects: Vec::with_capacity(ra.len() + rb.len()), bounds: Rect::default() };
        let mut spans = Vec::new();
        let mut previous_band = usize::MAX;
        let (mut ia, mut ib) = (0, 0);
        let mut y = ra.first().map_or(i32::MAX, |r| r.y()).min(rb.first().map_or(i32::MAX, |r| r.y()));
        while ia < ra.len() || ib < rb.len() {
            let a_end = if ia < ra.len() { band_end(ra, ia) } else { ia };
            let b_end = if ib < rb.len() { band_end(rb, ib) } else { ib };
            let a_active = ia < ra.len() && ra[ia].y() <= y;
            let b_active = ib < rb.len() && rb[ib].y() <= y;
            let mut next = i32::MAX;
            if ia < ra.len() {
                next = next.min(if a_active { ra[ia].bottom() } else { ra[ia].y() });
            }
            if ib < rb.len() {
                next = next.min(if b_active { rb[ib].bottom() } else { rb[ib].y() });
            }

            if a_active || b_active {
                let band_a = if a_active { &ra[ia..a_end] } else { &ra[ia..ia] };
                let band_b = if b_active { &rb[ib..b_end] } else { &rb[ib..ib] };
                combine_spans(band_a, band_b, op, &mut spans);
                append_band(&mut result.rects, &mut previous_band, y, next, &spans);
            }

            y = next;
            if a_active && ra[ia].bottom() == y {
                ia = a_end;
            }
            if b_active && rb[ib].bottom() == y {
                ib = b_end;
            }
            if op == Op::Intersect && (ia == ra.len() || ib == rb.len()) {
                break;
            }
            if op == Op::Subtract && ia == ra.len() {
                break;
            }
        }
        result.update_bounds();
        result
    }

    pub fn translate(&mut self, dx: i32, dy: i32) {
        if dx == 0 && dy == 0 {
            return;
        }
        for rect in &mut self.rects {
            rect.translate(dx, dy);
        }
        self.bounds.translate(dx, dy);
    }

    pub fn translated(&self, dx: i32, dy: i32) -> Region {
        let mut region = self.clone();
        region.translate(dx, dy);
        region
    }

    pub fn clear(&mut self) {
        self.rects.clear();
        self.bounds = Rect::default();
    }

    fn update_bounds(&mut self) {
        let (Some(first), Some(last)) = (self.rects.first(), self.rects.last()) else {
            self.bounds = Rect::default();
            return;
        };
        let left = self.rects.iter().map(|r| r.x()).min().unwrap_or(0);
        let right = self.rects.iter().map(|r| r.right()).max().unwrap_or(0);
        self.bounds = Rect::from_edges(left, first.y(), right, last.bottom());
    }
}

impl From<Rect> for Region {
    fn from(rect: Rect) -> Region {
        Region::from_rect(rect)
    }
}

impl PartialEq for Region {
    fn eq(&self, other: &Region) -> bool {
        self.rects == other.rects
    }
}

impl Eq for Region {}

impl<'a> IntoIterator for &'a Region {
    type Item = &'a Rect;
    type IntoIter = std::slice::Iter<'a, Rect>;
    fn into_iter(self) -> Self::IntoIter {
        self.rects.iter()
    }
}

macro_rules! operators {
    ($($trait:ident $method:ident $assign:ident $assign_method:ident => $combine:ident;)*) => {$(
        impl<R: Into<Region>> $trait<R> for Region {
            type Output = Region;
            fn $method(self, other: R) -> Region {
                self.$combine(&other.into())
            }
        }
        impl<R: Into<Region>> $trait<R> for &Region {
            type Output = Region;
            fn $method(self, other: R) -> Region {
                self.$combine(&other.into())
            }
        }
        impl<R: Into<Region>> $assign<R> for Region {
            fn $assign_method(&mut self, other: R) {
                *self = self.$combine(&other.into());
            }
        }
    )*};
}

operators! {
    BitOr bitor BitOrAssign bitor_assign => united;
    Add add AddAssign add_assign => united;
    BitAnd bitand BitAndAssign bitand_assign => intersected;
    Sub sub SubAssign sub_assign => subtracted;
    BitXor bitxor BitXorAssign bitxor_assign => xored;
}

impl fmt::Display for Region {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("{")?;
        for (i, rect) in self.rects.iter().enumerate() {
            if i > 0 {
                f.write_str("; ")?;
            }
            write!(f, "{rect}")?;
        }
        f.write_str("}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRID: i32 = 24;
    type Bitmap = Vec<bool>;

    fn rasterize_rect(rect: &Rect) -> Bitmap {
        let mut bits = vec![false; (GRID * GRID) as usize];
        for y in rect.y()..rect.bottom() {
            for x in rect.x()..rect.right() {
                bits[(y * GRID + x) as usize] = true;
            }
        }
        bits
    }

    fn rasterize(region: &Region) -> Bitmap {
        let mut bits = vec![false; (GRID * GRID) as usize];
        for rect in region {
            for (bit, on) in bits.iter_mut().zip(rasterize_rect(rect)) {
                assert!(!(*bit && on), "rectangles overlap in {region}");
                *bit |= on;
            }
        }
        bits
    }

    fn zip(a: &Bitmap, b: &Bitmap, f: impl Fn(bool, bool) -> bool) -> Bitmap {
        a.iter().zip(b).map(|(x, y)| f(*x, *y)).collect()
    }

    fn expect_canonical(region: &Region) {
        let rects = region.rects();
        let mut bounds = Rect::default();
        for (i, rect) in rects.iter().enumerate() {
            assert!(!rect.is_empty());
            bounds = bounds.united(rect);
            if i == 0 {
                continue;
            }
            let previous = &rects[i - 1];
            if previous.y() == rect.y() {
                assert_eq!(previous.bottom(), rect.bottom());
                assert!(previous.right() < rect.x(), "spans in a band touch");
            } else {
                assert!(previous.bottom() <= rect.y(), "bands overlap");
            }
        }
        assert_eq!(region.bounding_rect(), bounds);

        let mut bands = Vec::new();
        let mut i = 0;
        while i < rects.len() {
            let end = band_end(rects, i);
            bands.push((i, end));
            i = end;
        }
        for pair in bands.windows(2) {
            let ((ps, pe), (cs, ce)) = (pair[0], pair[1]);
            if rects[ps].bottom() != rects[cs].y() || pe - ps != ce - cs {
                continue;
            }
            let same = (0..pe - ps)
                .all(|k| rects[ps + k].x() == rects[cs + k].x() && rects[ps + k].right() == rects[cs + k].right());
            assert!(!same, "uncoalesced bands in {region}");
        }
    }

    #[test]
    fn empty_and_single() {
        let empty = Region::new();
        assert!(empty.is_empty());
        assert_eq!(empty.rect_count(), 0);
        assert_eq!(empty.bounding_rect(), Rect::default());
        assert!(Region::from_rect(Rect::new(5, 5, 0, 3)).is_empty());

        let one = Region::from_rect(Rect::new(1, 2, 3, 4));
        assert_eq!(one.rect_count(), 1);
        assert_eq!(one.bounding_rect(), Rect::new(1, 2, 3, 4));
        assert!(one.contains_point(Point::new(1, 2)));
        assert!(!one.contains_point(Point::new(4, 2)));
        assert!(one.contains(&Rect::new(1, 2, 3, 4)));
        assert!(!one.contains(&Rect::new(1, 2, 3, 5)));
        assert!(!one.contains(&Rect::default()));
    }

    #[test]
    fn union_coalesces() {
        let mut region = Region::from_rect(Rect::new(0, 0, 10, 5));
        region += Rect::new(0, 5, 10, 5);
        assert_eq!(region.rect_count(), 1);
        assert_eq!(region, Region::from_rect(Rect::new(0, 0, 10, 10)));
        region |= Rect::new(10, 0, 5, 10);
        assert_eq!(region, Region::from_rect(Rect::new(0, 0, 15, 10)));
        expect_canonical(&region);
    }

    #[test]
    fn subtract_makes_hole() {
        let region = Region::from_rect(Rect::new(0, 0, 10, 10)) - Rect::new(3, 3, 4, 4);
        assert_eq!(region.rect_count(), 4);
        assert!(!region.contains_point(Point::new(3, 3)));
        assert!(region.contains_point(Point::new(2, 3)));
        assert!(region.contains_point(Point::new(7, 6)));
        assert!(!region.contains(&Rect::new(0, 0, 10, 10)));
        assert!(region.contains(&Rect::new(0, 0, 10, 3)));
        assert!(region.intersects_rect(&Rect::new(2, 2, 2, 2)));
        assert!(!region.intersects_rect(&Rect::new(3, 3, 4, 4)));
        assert_eq!(region.bounding_rect(), Rect::new(0, 0, 10, 10));
        expect_canonical(&region);
        assert_eq!(&region + Rect::new(3, 3, 4, 4), Region::from_rect(Rect::new(0, 0, 10, 10)));
    }

    #[test]
    fn xor_and_intersect() {
        let a = Region::from_rect(Rect::new(0, 0, 10, 10));
        let b = Region::from_rect(Rect::new(5, 0, 10, 10));
        assert_eq!(&a ^ b.clone(), Region::from_rects(&[Rect::new(0, 0, 5, 10), Rect::new(10, 0, 5, 10)]));
        assert_eq!(&a & b.clone(), Region::from_rect(Rect::new(5, 0, 5, 10)));
        assert!((&a & Rect::new(20, 20, 5, 5)).is_empty());
        assert!(a.intersects(&b));
        assert!(!a.intersects(&Region::from_rect(Rect::new(10, 0, 5, 5))));
    }

    #[test]
    fn translate_and_iterate() {
        let mut region = Region::from_rects(&[Rect::new(0, 0, 2, 2), Rect::new(4, 0, 2, 2)]);
        region.translate(10, 20);
        let rects: Vec<Rect> = region.iter().copied().collect();
        assert_eq!(rects, [Rect::new(10, 20, 2, 2), Rect::new(14, 20, 2, 2)]);
        assert_eq!(region.bounding_rect(), Rect::new(10, 20, 6, 2));
        assert_eq!(region.translated(-10, -20).bounding_rect(), Rect::new(0, 0, 6, 2));
        region.clear();
        assert!(region.is_empty());
    }

    #[test]
    fn extreme_coordinates() {
        let all = Rect::new(-0x3FFFFFFF, -0x3FFFFFFF, 0x7FFFFFFE, 0x7FFFFFFE);
        let mut region = Region::from_rect(all);
        region -= Rect::new(0, 0, 10, 10);
        assert_eq!(region.rect_count(), 4);
        assert_eq!(region.bounding_rect(), all);
        region += Rect::new(0, 0, 10, 10);
        assert_eq!(region, Region::from_rect(all));
    }

    #[test]
    fn equality_is_structural() {
        let a = Region::from_rect(Rect::new(0, 0, 4, 4)) + Rect::new(4, 0, 4, 2) + Rect::new(0, 4, 2, 2);
        let b = Region::from_rect(Rect::new(0, 4, 2, 2)) + Rect::new(0, 0, 8, 2) + Rect::new(0, 2, 4, 2);
        assert_eq!(a, b);
        assert_eq!(a.to_string(), b.to_string());
        assert_eq!(Region::from_rect(Rect::new(1, 2, 3, 4)).to_string(), "{1,2 3x4}");
    }

    // A small deterministic generator for the random comparison.
    struct Random(u64);

    impl Random {
        fn below(&mut self, n: i32) -> i32 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((self.0 >> 33) % n as u64) as i32
        }
    }

    fn random_rect(random: &mut Random) -> Rect {
        let (x1, y1, x2, y2) = (random.below(GRID), random.below(GRID), random.below(GRID), random.below(GRID));
        Rect::from_edges(x1.min(x2), y1.min(y2), x1.max(x2) + 1, y1.max(y2) + 1)
    }

    fn random_region(random: &mut Random) -> (Region, Bitmap) {
        let mut region = Region::new();
        let mut bits = vec![false; (GRID * GRID) as usize];
        for _ in 0..random.below(7) {
            let rect = random_rect(random);
            let pixels = rasterize_rect(&rect);
            match random.below(4) {
                0 | 1 => {
                    region += rect;
                    bits = zip(&bits, &pixels, |a, b| a | b);
                }
                2 => {
                    region -= rect;
                    bits = zip(&bits, &pixels, |a, b| a & !b);
                }
                _ => {
                    region ^= rect;
                    bits = zip(&bits, &pixels, |a, b| a ^ b);
                }
            }
        }
        (region, bits)
    }

    #[test]
    fn random_against_bitmap() {
        let mut random = Random(20261015);
        for _ in 0..4000 {
            let (a, bits_a) = random_region(&mut random);
            let (b, bits_b) = random_region(&mut random);
            assert_eq!(rasterize(&a), bits_a, "{a}");
            assert_eq!(rasterize(&b), bits_b, "{b}");
            expect_canonical(&a);

            for (result, expected) in [
                (&a | b.clone(), zip(&bits_a, &bits_b, |x, y| x | y)),
                (&a & b.clone(), zip(&bits_a, &bits_b, |x, y| x & y)),
                (&a - b.clone(), zip(&bits_a, &bits_b, |x, y| x & !y)),
                (&a ^ b.clone(), zip(&bits_a, &bits_b, |x, y| x ^ y)),
            ] {
                assert_eq!(rasterize(&result), expected, "{a} with {b}");
                expect_canonical(&result);
            }
            assert_eq!(a.intersects(&b), zip(&bits_a, &bits_b, |x, y| x & y).contains(&true));
            assert_eq!(a == b, bits_a == bits_b);

            let rect = random_rect(&mut random);
            let rect_bits = rasterize_rect(&rect);
            assert_eq!(a.contains(&rect), !zip(&rect_bits, &bits_a, |r, x| r & !x).contains(&true));
            assert_eq!(a.intersects_rect(&rect), zip(&rect_bits, &bits_a, |r, x| r & x).contains(&true));
            let point = Point::new(rect.x(), rect.y());
            assert_eq!(a.contains_point(point), bits_a[(point.y * GRID + point.x) as usize]);

            let mut pixels = Vec::new();
            for y in 0..GRID {
                for x in 0..GRID {
                    if bits_a[(y * GRID + x) as usize] {
                        pixels.push(Rect::new(x, y, 1, 1));
                    }
                }
            }
            assert_eq!(Region::from_rects(&pixels), a);
        }
    }
}
