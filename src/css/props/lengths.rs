use gpui::{AbsoluteLength, DefiniteLength, px};
use lightningcss::values::calc::{Calc, MathFunction};
use lightningcss::values::length::{Length as CssLength, LengthPercentage, LengthValue};
use lightningcss::values::percentage::DimensionPercentage;

use crate::css::warn_once;

use super::{Builder, REM, finite};

/// A calc() as `min()`s and `max()`s of `fraction * size + px` terms: what `gpui::CalcExpr` runs.
#[derive(Clone, Debug, PartialEq)]
enum CalcTree {
    Linear(f32, f32),
    Min(Vec<CalcTree>),
    Max(Vec<CalcTree>),
}

impl CalcTree {
    /// Sums distribute over min and max: min(a, b) + c is min(a + c, b + c).
    fn add(self, other: CalcTree) -> CalcTree {
        use CalcTree::*;
        match (self, other) {
            (Linear(f, p), Linear(g, q)) => Linear(f + g, p + q),
            (Min(v), o) => Min(v.into_iter().map(|e| e.add(o.clone())).collect()),
            (Max(v), o) => Max(v.into_iter().map(|e| e.add(o.clone())).collect()),
            (l, o) => o.add(l),
        }
    }

    /// A min or max of terms with one fraction is one term (`min(10px, 1rem)`).
    fn simplified(self) -> CalcTree {
        let (v, min) = match &self {
            CalcTree::Min(v) => (v, true),
            CalcTree::Max(v) => (v, false),
            CalcTree::Linear(..) => return self,
        };
        let terms: Option<Vec<(f32, f32)>> =
            v.iter().map(|e| if let CalcTree::Linear(f, p) = e { Some((*f, *p)) } else { None }).collect();
        match terms {
            Some(t) if !t.is_empty() && t.iter().all(|(f, _)| *f == t[0].0) => {
                let px = t.iter().map(|(_, p)| *p);
                CalcTree::Linear(t[0].0, if min { px.fold(f32::INFINITY, f32::min) } else { px.fold(f32::NEG_INFINITY, f32::max) })
            }
            _ => self,
        }
    }

    /// A negative factor turns min into max.
    fn times(self, n: f32) -> CalcTree {
        use CalcTree::*;
        let all = |v: Vec<CalcTree>| v.into_iter().map(|e| e.times(n)).collect();
        match self {
            Linear(f, p) => Linear(f * n, p * n),
            Min(v) if n >= 0.0 => Min(all(v)),
            Max(v) if n >= 0.0 => Max(all(v)),
            Min(v) => Max(all(v)),
            Max(v) => Min(all(v)),
        }
    }

    /// Appends its `taffy::eval_calc` ops; returns how many values they leave pending at most.
    fn flatten(&self, out: &mut Vec<f32>) -> usize {
        let (op, v) = match self {
            CalcTree::Linear(f, p) => {
                out.extend([0.0, *f, *p]);
                return 1;
            }
            CalcTree::Min(v) => (1.0, v),
            CalcTree::Max(v) => (2.0, v),
        };
        let depth = v.iter().enumerate().map(|(i, e)| i + e.flatten(out)).max().unwrap_or(0);
        out.extend([op, v.len() as f32, 0.0]);
        depth.max(1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Lp {
    Px(f32),
    Fraction(f32),
}

/// One length as (fraction of its axis, px). Expressions are already evaluated by the callers
/// that produce translations; anything still symbolic contributes nothing here.
pub(super) fn length_parts(l: DefiniteLength) -> (f32, f32) {
    match l {
        DefiniteLength::Absolute(AbsoluteLength::Pixels(p)) => (0.0, f32::from(p)),
        DefiniteLength::Absolute(AbsoluteLength::Rems(r)) => (0.0, r.0 * REM),
        DefiniteLength::Fraction(f) => (f, 0.0),
        DefiniteLength::Calc(f, p) => (f, f32::from(p)),
        DefiniteLength::Expr(_) => (0.0, 0.0),
    }
}

pub(super) fn parts_length(fraction: f32, pixels: f32) -> DefiniteLength {
    match (fraction != 0.0, pixels != 0.0) {
        (true, true) => DefiniteLength::Calc(fraction, px(pixels)),
        (true, false) => DefiniteLength::Fraction(fraction),
        _ => DefiniteLength::Absolute(AbsoluteLength::Pixels(px(pixels))),
    }
}

impl Builder<'_> {
    pub(super) fn length_value(&self, v: &LengthValue, font_px: f32) -> Option<f32> {
        Some(match v {
            LengthValue::Rem(n) => n * REM * self.ctx.zoom,
            LengthValue::Em(n) => n * font_px,
            LengthValue::Ch(n) => n * self.ctx.ch * font_px,
            LengthValue::Rch(n) => n * self.ctx.ch * REM,
            // shortcut: typical x-height, cap height and line height, not the font's or the element's.
            LengthValue::Ex(n) => n * 0.5 * font_px,
            LengthValue::Rex(n) => n * 0.5 * REM,
            LengthValue::Cap(n) => n * 0.7 * font_px,
            LengthValue::Rcap(n) => n * 0.7 * REM,
            LengthValue::Ic(n) => n * font_px,
            LengthValue::Ric(n) => n * REM,
            LengthValue::Lh(n) => n * 1.5 * font_px,
            LengthValue::Rlh(n) => n * 1.5 * REM,
            // A desktop window has no collapsing browser chrome: small, large and dynamic viewports match.
            LengthValue::Vw(n)
            | LengthValue::Svw(n)
            | LengthValue::Lvw(n)
            | LengthValue::Dvw(n) => n * self.ctx.vw / 100.0,
            LengthValue::Vh(n)
            | LengthValue::Svh(n)
            | LengthValue::Lvh(n)
            | LengthValue::Dvh(n) => n * self.ctx.vh / 100.0,
            LengthValue::Vmin(n) => n * self.ctx.vw.min(self.ctx.vh) / 100.0,
            LengthValue::Vmax(n) => n * self.ctx.vw.max(self.ctx.vh) / 100.0,
            v => match v.to_px() {
                Some(p) => p * self.ctx.zoom,
                None => {
                    warn_once(&format!("length unit in {v:?}"));
                    return None;
                }
            },
        })
    }

    pub(super) fn length(&self, l: &CssLength) -> Option<f32> {
        match l {
            CssLength::Value(v) => self.length_value(v, self.ctx.font_px).map(finite),
            CssLength::Calc(c) => self.calc_px(c, &|v: &CssLength| self.length(v)),
        }
    }

    pub(super) fn lp(&self, l: &LengthPercentage) -> Option<Lp> {
        let r = self.lp_exact(l);
        if r.is_none() && matches!(l, DimensionPercentage::Calc(_)) {
            warn_once("calc() mixing percentages and lengths");
        }
        r
    }

    /// `lp` without the warning, for callers that take a mixed calc() another way.
    pub(super) fn lp_exact(&self, l: &LengthPercentage) -> Option<Lp> {
        match l {
            DimensionPercentage::Dimension(v) => self
                .length_value(v, self.ctx.font_px)
                .map(|p| Lp::Px(finite(p))),
            DimensionPercentage::Percentage(p) => Some(Lp::Fraction(p.0)),
            // All lengths or all percentages (Tailwind's `calc(1/2 * -100%)`); a mix needs layout.
            DimensionPercentage::Calc(c) => {
                let px = |v: &LengthPercentage| match self.lp_exact(v) {
                    Some(Lp::Px(p)) => Some(p),
                    _ => None,
                };
                let fraction = |v: &LengthPercentage| match self.lp_exact(v) {
                    Some(Lp::Fraction(f)) => Some(f),
                    _ => None,
                };
                match (self.calc_eval(c, &px), self.calc_eval(c, &fraction)) {
                    (Some(p), _) => Some(Lp::Px(p)),
                    (None, Some(f)) => Some(Lp::Fraction(f)),
                    (None, None) => None,
                }
            }
        }
    }

    /// Only calc() that reduces to a single absolute length is expressible in gpui.
    fn calc_px<V>(&self, c: &Calc<V>, value: &dyn Fn(&V) -> Option<f32>) -> Option<f32> {
        let r = self.calc_eval(c, value);
        if r.is_none() {
            warn_once("calc() mixing percentages and lengths");
        }
        r
    }

    /// calc() over values `value` can resolve to one number (all px, or all fractions).
    fn calc_eval<V>(&self, c: &Calc<V>, value: &dyn Fn(&V) -> Option<f32>) -> Option<f32> {
        let all = |cs: &[Calc<V>]| {
            cs.iter()
                .map(|c| self.calc_eval(c, value))
                .collect::<Option<Vec<f32>>>()
        };
        let r = match c {
            Calc::Value(v) => value(v),
            Calc::Sum(a, b) => self
                .calc_eval(a, value)
                .zip(self.calc_eval(b, value))
                .map(|(a, b)| a + b),
            Calc::Product(n, v) => self.calc_eval(v, value).map(|v| n * v),
            Calc::Function(f) => match f.as_ref() {
                MathFunction::Calc(c) => self.calc_eval(c, value),
                MathFunction::Min(cs) => all(cs).and_then(|v| v.into_iter().reduce(f32::min)),
                MathFunction::Max(cs) => all(cs).and_then(|v| v.into_iter().reduce(f32::max)),
                MathFunction::Clamp(lo, v, hi) => {
                    let (lo, v, hi) = (
                        self.calc_eval(lo, value)?,
                        self.calc_eval(v, value)?,
                        self.calc_eval(hi, value)?,
                    );
                    Some(v.clamp(lo, hi.max(lo)))
                }
                MathFunction::Abs(c) => self.calc_eval(c, value).map(f32::abs),
                _ => None,
            },
            _ => None,
        };
        r.map(finite)
    }

    /// A length-percentage as (fraction of the box, px), for a `calc()` that adds the two.
    pub(super) fn lp_parts(&self, l: &LengthPercentage) -> Option<(f32, f32)> {
        match l {
            // Not parts by parts: max(10%, 20px) isn't max(10%, 0) + max(0, 20px).
            DimensionPercentage::Calc(c) => match self.calc_expr(c)? {
                CalcTree::Linear(fraction, length) => Some((fraction, length)),
                _ => None,
            },
            _ => match self.lp_exact(l)? {
                Lp::Px(p) => Some((0.0, p)),
                Lp::Fraction(f) => Some((f, 0.0)),
            },
        }
    }

    /// A layout length; a calc() adding a percentage and a length stays one (`calc(100% + 14px)`).
    pub(super) fn definite(&self, l: &LengthPercentage) -> Option<DefiniteLength> {
        if let DimensionPercentage::Calc(_) = l
            && let Some((fraction, length)) = self.lp_parts(l)
            && fraction != 0.0
            && length != 0.0
        {
            return Some(DefiniteLength::Calc(fraction, px(length)));
        }
        if let DimensionPercentage::Calc(c) = l
            && self.lp_exact(l).is_none()
            && let Some(e) = self.calc_expr(c)
        {
            let mut ops = Vec::new();
            if e.flatten(&mut ops) <= gpui::CalcExpr::DEPTH {
                return Some(DefiniteLength::Expr(gpui::CalcExpr::new(&ops)));
            }
        }
        self.lp(l).map(Into::into)
    }

    /// A calc() of percentages and lengths, `min()`s, `max()`s and `clamp()`s included.
    fn calc_expr(&self, c: &Calc<LengthPercentage>) -> Option<CalcTree> {
        let all = |cs: &[Calc<LengthPercentage>]| cs.iter().map(|c| self.calc_expr(c)).collect::<Option<Vec<_>>>();
        Some(match c {
            Calc::Value(v) => match v.as_ref() {
                DimensionPercentage::Calc(c) => self.calc_expr(c)?,
                v => {
                    let (fraction, length) = self.lp_parts(v)?;
                    CalcTree::Linear(fraction, length)
                }
            },
            Calc::Sum(a, b) => self.calc_expr(a)?.add(self.calc_expr(b)?),
            Calc::Product(n, v) => self.calc_expr(v)?.times(*n),
            Calc::Function(f) => match f.as_ref() {
                MathFunction::Calc(c) => self.calc_expr(c)?,
                MathFunction::Min(cs) => CalcTree::Min(all(cs)?).simplified(),
                MathFunction::Max(cs) => CalcTree::Max(all(cs)?).simplified(),
                MathFunction::Clamp(lo, v, hi) => CalcTree::Max(vec![
                    self.calc_expr(lo)?,
                    CalcTree::Min(vec![self.calc_expr(v)?, self.calc_expr(hi)?]).simplified(),
                ])
                .simplified(),
                _ => return None,
            },
            _ => return None,
        })
    }
}

impl From<Lp> for DefiniteLength {
    fn from(l: Lp) -> Self {
        match l {
            Lp::Px(p) => DefiniteLength::Absolute(AbsoluteLength::Pixels(px(p))),
            Lp::Fraction(f) => DefiniteLength::Fraction(f),
        }
    }
}
