//! Shared grids and coercion helpers used by the Radio Model layout description.

use ezsdr_kernel::module_api::RejectedRequest;
use ezsdr_kernel::spec::{Coercion, Constraint, Key, Scalar, Value, close};

/// A configuration key's admissible values (RM-8).
#[derive(Clone, PartialEq, Debug)]
pub enum Grid {
    /// An ascending list of values.
    Values(Vec<f64>),
    /// Every integer in `lo..=hi`.
    Integer {
        /// The least value.
        lo: i64,
        /// The greatest value.
        hi: i64,
    },
    /// Multiples of `step` in `lo..=hi`; a step of 0 means no grid.
    Step {
        /// The least value.
        lo: f64,
        /// The greatest value.
        hi: f64,
        /// The grid spacing, 0 for none.
        step: f64,
    },
}

impl Grid {
    /// The least value (RM-8).
    pub fn min(&self) -> f64 {
        match self {
            Grid::Values(values) => values[0],
            Grid::Integer { lo, .. } => *lo as f64,
            Grid::Step { lo, .. } => *lo,
        }
    }

    /// The greatest value (RM-8).
    pub fn max(&self) -> f64 {
        match self {
            Grid::Values(values) => *values.last().expect("nonempty grid"),
            Grid::Integer { hi, .. } => *hi as f64,
            Grid::Step { hi, .. } => *hi,
        }
    }

    /// The grid spacing of a `Step` grid, 0 otherwise (RM-4's step keys).
    pub fn step(&self) -> f64 {
        match self {
            Grid::Step { step, .. } => *step,
            Grid::Values(_) | Grid::Integer { .. } => 0.0,
        }
    }

    /// Whether `value` is on the grid (RM-8).
    pub fn contains(&self, value: f64) -> bool {
        if !value.is_finite() || value < self.min() || value > self.max() {
            return false;
        }
        match self {
            Grid::Values(values) => values.contains(&value),
            Grid::Integer { .. } => value.fract() == 0.0,
            Grid::Step { step: 0.0, .. } => true,
            Grid::Step { step, .. } => {
                let units = value / step;
                units.is_finite() && units.fract() == 0.0
            }
        }
    }

    /// The grid value `value` is (RM-8, SB-6a): the one grid value [`close`] to it, so a value computed in double precision reaches its grid value; `None` when none is, or `value` is not finite. A continuous grid takes any value in its range as itself and snaps a value a hair outside an end to it. Never `-0.0`.
    pub fn snap(&self, value: f64) -> Option<f64> {
        let point = match self {
            Grid::Values(values) => values.iter().copied().min_by(|a, b| (a - value).abs().total_cmp(&(b - value).abs()))?,
            Grid::Integer { .. } => value.round(),
            Grid::Step { lo, hi, step: 0.0 } => value.clamp(*lo, *hi),
            Grid::Step { step, .. } => (value / step).round() * step,
        };
        (value.is_finite() && point >= self.min() && point <= self.max() && close(value, point)).then_some(point + 0.0)
    }

    /// The nearest grid value, ties to the lower (RM-8).
    pub fn nearest(&self, value: f64) -> Option<f64> {
        if !value.is_finite() || value < self.min() || value > self.max() {
            return None;
        }
        match self {
            Grid::Values(values) => values.iter().copied().min_by(|a, b| (a - value).abs().total_cmp(&(b - value).abs()).then_with(|| a.total_cmp(b))),
            Grid::Integer { lo, hi } => (value.fract() == 0.0 && value >= *lo as f64 && value <= *hi as f64).then_some(value),
            Grid::Step { step: 0.0, .. } => Some(value),
            Grid::Step { lo, hi, step } => {
                let f = (value / step).floor();
                let r = value / step - f;
                let rounded = if r > 0.5 { f + 1.0 } else { f };
                let grid_value = rounded * step;
                (grid_value >= *lo && grid_value <= *hi).then_some(grid_value)
            }
        }
    }

    /// The least grid value at or above `bound` (RM-8).
    pub fn at_or_above(&self, bound: f64) -> Option<f64> {
        if !bound.is_finite() {
            return None;
        }
        match self {
            Grid::Values(values) => values.iter().copied().find(|v| *v >= bound),
            Grid::Integer { lo, hi } => {
                if bound > *hi as f64 {
                    None
                } else {
                    Some(bound.ceil().max(*lo as f64))
                }
            }
            Grid::Step { lo, hi, step: 0.0 } => {
                let value = bound.max(*lo);
                (value <= *hi).then_some(value)
            }
            Grid::Step { lo, hi, step } => {
                let value = (bound.max(*lo) / step).ceil() * step;
                (value <= *hi).then_some(value)
            }
        }
    }

    /// The greatest grid value at or below `bound` (RM-8).
    pub fn at_or_below(&self, bound: f64) -> Option<f64> {
        if !bound.is_finite() {
            return None;
        }
        match self {
            Grid::Values(values) => values.iter().rev().copied().find(|v| *v <= bound),
            Grid::Integer { lo, hi } => {
                if bound < *lo as f64 {
                    None
                } else {
                    Some(bound.floor().min(*hi as f64))
                }
            }
            Grid::Step { lo, hi, step: 0.0 } => {
                let value = bound.min(*hi);
                (value >= *lo).then_some(value)
            }
            Grid::Step { lo, hi, step } => {
                let value = (bound.min(*hi) / step).floor() * step;
                (value >= *lo).then_some(value)
            }
        }
    }
}

pub(crate) fn rejected(key: &Key, requested: &Constraint, reason: String) -> RejectedRequest {
    RejectedRequest { key: key.clone(), requested: requested.clone(), reason }
}

fn number(value: &Scalar) -> Option<f64> {
    match value {
        Scalar::Int(value) => Some(*value as f64),
        Scalar::Num(value) => Some(value.get()),
        _ => None,
    }
}

/// A profile's number, which a JSON document cannot make non-finite.
pub(crate) fn num(x: f64) -> Scalar {
    Scalar::try_from(x).expect("a profile number is finite")
}

/// The grid value a request names (RM-8, SB-6a): only a `Num` is within the tolerance of a grid value, an `Int` is exact, as the Kernel's re-match reads it.
fn snap_num(grid: &Grid, requested: &Scalar) -> Option<f64> {
    match requested {
        Scalar::Num(value) => grid.snap(value.get()),
        _ => None,
    }
}

/// The least and greatest grid values within the bounds (RM-8), a `Num` bound within SB-6a's tolerance of a grid value naming it; an error when there is none.
fn span(grid: &Grid, constraint: &Constraint, min: Option<&Scalar>, max: Option<&Scalar>) -> Result<(f64, f64), String> {
    let low = bound(min, grid.min())?;
    let high = bound(max, grid.max())?;
    let first = min.and_then(|scalar| snap_num(grid, scalar)).or_else(|| grid.at_or_above(low));
    let last = max.and_then(|scalar| snap_num(grid, scalar)).or_else(|| grid.at_or_below(high));
    first.zip(last).filter(|(first, last)| first <= last).ok_or_else(|| format!("RM-8: no grid value satisfies {constraint}"))
}

/// RM-8: `range` only filters. The one grid value within the bounds; several are refused, never chosen among.
pub(crate) fn the_only(grid: &Grid, constraint: &Constraint, min: Option<&Scalar>, max: Option<&Scalar>) -> Result<f64, String> {
    let (first, last) = span(grid, constraint, min, max)?;
    if first < last {
        return Err(format!("RM-8: `range` only filters, and the device can take several values there, {first} to {last}: ask `nearest` to choose one"));
    }
    Ok(first)
}

/// RM-8: the grid value within the bounds nearest to `value`, the lower of two equally near; `value` itself must be inside the grid's range.
pub(crate) fn nearest_within(grid: &Grid, constraint: &Constraint, value: &Scalar, min: Option<&Scalar>, max: Option<&Scalar>) -> Result<f64, String> {
    let asked = number(value).ok_or_else(|| "RM-4: numeric configuration needs a number".to_owned())?;
    let snapped = snap_num(grid, value);
    if snapped.is_none() && !(grid.min()..=grid.max()).contains(&asked) {
        return Err(format!("RM-8: {asked} is outside {}..{}", grid.min(), grid.max()));
    }
    let (first, last) = span(grid, constraint, min, max)?;
    let inside = snapped.unwrap_or(asked).clamp(first, last);
    // `Grid::nearest` takes only whole numbers on an `Integer` grid; rounding is what is asked here.
    // Compared with the half, not shifted by it: a shift rounds near -0.5 and past 2^52. `+ 0.0` keeps -0.0 out.
    let low = inside.floor() + 0.0;
    let inside = match grid {
        Grid::Integer { .. } if inside > low + 0.5 => low + 1.0,
        Grid::Integer { .. } => low,
        _ => inside,
    };
    grid.nearest(inside).ok_or_else(|| format!("RM-8: no grid value satisfies {constraint}"))
}

pub(crate) fn coerce_numeric(key: &Key, constraint: &Constraint, grid: &Grid, default: Option<&Value>, whole_hertz: bool) -> Result<(Value, Option<Coercion>), String> {
    let requested_eq = match constraint {
        Constraint::Eq { value } => Some(value),
        _ => None,
    };
    let value = match constraint {
        Constraint::Eq { value: scalar } => {
            let Some(value) = number(scalar) else {
                return Err("RM-4: numeric configuration needs a number".to_owned());
            };
            match snap_num(grid, scalar) {
                Some(point) => point,
                None if whole_hertz && value.fract() != 0.0 => return Err("RM-8: this device represents a rate as whole hertz".to_owned()),
                None => grid.nearest(value).ok_or_else(|| format!("RM-8: {value} is outside {}..{}", grid.min(), grid.max()))?,
            }
        }
        Constraint::Nearest { value, min, max } => nearest_within(grid, constraint, value, min.as_ref(), max.as_ref())?,
        Constraint::Range { min, max } => the_only(grid, constraint, min.as_ref(), max.as_ref())?,
        Constraint::Set { values } => values
            .iter()
            .find_map(|member| snap_num(grid, member).or_else(|| number(member).filter(|value| matches!(member, Scalar::Int(_)) && grid.contains(*value))))
            .ok_or_else(|| format!("RM-8: no grid value satisfies {constraint}"))?,
        Constraint::Present {} => default.ok_or_else(|| "RM-5: no default".to_owned())?.as_scalar().and_then(number).ok_or_else(|| "RM-5: numeric default is invalid".to_owned())?,
    };
    let applied = Value::from(num(value));
    let coercion = requested_eq.and_then(|requested| {
        // SB-6a: the change is judged as the Kernel judges it: a `Num` is its grid value within the tolerance, an `Int` only when numerically equal.
        let same = match requested {
            Scalar::Num(requested) => close(requested.get(), value),
            requested => number(requested) == Some(value),
        };
        (!same).then(|| Coercion { key: key.clone(), requested: Value::from(requested.clone()), applied: applied.clone(), reason: "RM-8: nearest grid value".to_owned() })
    });
    Ok((applied, coercion))
}

pub(crate) fn coerce_antenna(constraint: &Constraint, allowed: &[String], default: Option<&Value>) -> Result<(Value, Option<Coercion>), String> {
    let known = |name: &str| allowed.iter().any(|allowed| allowed == name);
    match constraint {
        Constraint::Eq { value: Scalar::Str(value) } if known(value) => Ok((Value::from(value.as_str()), None)),
        Constraint::Set { values } => values
            .iter()
            .find_map(|value| match value {
                Scalar::Str(value) if known(value) => Some(Value::from(value.as_str())),
                _ => None,
            })
            .map(|value| (value, None))
            .ok_or_else(|| "RM-8: no requested antenna is available".to_owned()),
        Constraint::Present {} => Ok((default.cloned().ok_or("RM-5: no default")?, None)),
        Constraint::Eq { value: Scalar::Str(value) } => Err(format!("RM-8: {value} is not an antenna of this channel, whose antennas are {allowed:?}")),
        _ => Err("RM-4: antenna must be a supported string".to_owned()),
    }
}

/// UR-13 (design 33 D5): whether a device's `rates` — UHD's `(start, stop, step)` ranges at
/// one channel — are the `grid`'s rates, as a *set*: every value in exactly one of them,
/// whatever order the device reports. A `Step` grid expands like a range; a grid this
/// cannot enumerate (`Integer`, or a `Step` with step 0, an interval) is never equal to a
/// device's finite answer, and an answer with a range that names no finite set equals no grid. The one place the comparison is read (BP0 measures the real
/// ranges; the fake reports singletons).
pub fn rate_set_matches(grid: &Grid, ranges: &[(f64, f64, f64)]) -> bool {
    let expand = |first: f64, last: f64, step: f64| -> Option<Vec<f64>> {
        if first == last && first.is_finite() {
            return Some(vec![first]);
        }
        let count = ((last - first) / step).floor();
        // An interval (step 0), a reversed or non-finite range and an endless list name no finite set.
        (step > 0.0 && step.is_finite() && (0.0..=10_000.0).contains(&count)).then(|| (0..=count as i64).map(|i| first + i as f64 * step).collect())
    };
    let expected = match grid {
        Grid::Values(values) => Some(values.clone()),
        Grid::Step { lo, hi, step } if *step > 0.0 => expand(*lo, *hi, *step),
        _ => None,
    };
    let reported: Option<Vec<Vec<f64>>> = ranges.iter().map(|(start, stop, step)| expand(*start, *stop, *step)).collect();
    let (Some(mut expected), Some(reported)) = (expected, reported) else { return false };
    let mut reported = reported.concat();
    let order = |a: &f64, b: &f64| a.total_cmp(b);
    expected.sort_by(order);
    reported.sort_by(order);
    expected.dedup();
    reported.dedup();
    expected == reported
}

fn bound(value: Option<&Scalar>, default: f64) -> Result<f64, String> {
    match value {
        None => Ok(default),
        Some(value) => number(value).ok_or_else(|| "RM-4: numeric bound needs a number".to_owned()),
    }
}
