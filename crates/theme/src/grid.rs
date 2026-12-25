//! The free home screen: everything on it stands on a grid of 12×12 cells that covers the
//! whole screen, and nothing may stand on anything else. The window's mouse and the
//! assistant's actions both go through here, so they obey the same rules.

use std::collections::BTreeMap;

use serde_json::{json, Value};

use crate::look::{Card, Look, TodaySide};

pub const COLS: u8 = 12;
pub const ROWS: u8 = 12;
/// the greeting with the status, and the voice button; the rest are `home.cards`
pub const HELLO: &str = "hello";
pub const ORB: &str = "orb";

/// a place in cells: the left top corner and the size
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    pub x: u8,
    pub y: u8,
    pub w: u8,
    pub h: u8,
}

/// who stands where
pub type Places = BTreeMap<String, Cell>;

/// every thing on home with its place, and those there was no room for
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Arranged {
    pub places: Places,
    pub no_room: Vec<String>,
}

const fn cell(x: u8, y: u8, w: u8, h: u8) -> Cell {
    Cell { x, y, w, h }
}

impl Cell {
    pub fn overlaps(&self, o: &Cell) -> bool {
        self.x < o.x + o.w && o.x < self.x + self.w && self.y < o.y + o.h && o.y < self.y + self.h
    }

    /// on the grid and not smaller than `name` can be
    fn check(&self, name: &str) -> Result<(), String> {
        let (w, h) = min_size(name);
        if self.w < w || self.h < h {
            return Err(format!("{name}: the smallest size is {w}×{h} cells"));
        }
        if u16::from(self.x) + u16::from(self.w) > u16::from(COLS)
            || u16::from(self.y) + u16::from(self.h) > u16::from(ROWS)
        {
            return Err(format!(
                "{name}: x+w and y+h must stay within {COLS}×{ROWS}"
            ));
        }
        Ok(())
    }
}

pub fn min_size(name: &str) -> (u8, u8) {
    match name {
        ORB => (3, 4),
        _ => (2, 2),
    }
}

/// the grid's names: `hello`, `orb` and the cards. `link` has no place: the status in the
/// greeting says the same
fn check_name(name: &str) -> Result<(), String> {
    if name == HELLO || name == ORB {
        return Ok(());
    }
    match name.parse::<Card>() {
        Ok(Card::Link) => Err("link has no place on the grid".into()),
        Ok(_) => Ok(()),
        Err(_) => Err(format!(
            "'{name}': expected hello, orb, suggest, reply, last_chat or block:<id>"
        )),
    }
}

fn read(name: &str, v: &Value) -> Result<Cell, String> {
    check_name(name)?;
    let n: Vec<u8> = v
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|n| n.as_u64().and_then(|n| u8::try_from(n).ok()))
        .collect();
    let [x, y, w, h] = n[..] else {
        return Err(format!(
            "{name}: expected [x, y, w, h], four whole numbers of cells"
        ));
    };
    let c = cell(x, y, w, h);
    c.check(name)?;
    Ok(c)
}

/// two that stand on each other
pub fn clash(places: &Places) -> Option<(&str, &str)> {
    let all: Vec<_> = places.iter().collect();
    all.iter().enumerate().find_map(|(i, (a, ca))| {
        let other = all[i + 1..].iter().find(|(_, cb)| ca.overlaps(cb));
        other.map(|(b, _)| (a.as_str(), b.as_str()))
    })
}

/// `{"orb": [x, y, w, h], …}`, every rule checked
pub fn parse(v: &Value) -> Result<Places, String> {
    let obj = v
        .as_object()
        .ok_or_else(|| "expected an object: name to [x, y, w, h]".to_string())?;
    let mut out = Places::new();
    for (name, v) in obj {
        out.insert(name.clone(), read(name, v)?);
    }
    if let Some((a, b)) = clash(&out) {
        return Err(format!("{a} and {b} stand on each other"));
    }
    Ok(out)
}

/// [`parse`] for a file edited by hand: what breaks a rule is left out, with the reason
pub fn parse_lenient(v: &Value) -> (Places, Vec<String>) {
    let (mut out, mut bad) = (Places::new(), Vec::new());
    let Some(obj) = v.as_object() else {
        return (out, vec!["expected an object".into()]);
    };
    for (name, v) in obj {
        match read(name, v) {
            Ok(c) if out.values().any(|o| c.overlaps(o)) => {
                bad.push(format!("{name}: stands on something else"))
            }
            Ok(c) => {
                out.insert(name.clone(), c);
            }
            Err(e) => bad.push(e),
        }
    }
    (out, bad)
}

pub fn to_json(places: &Places) -> Value {
    places
        .iter()
        .map(|(n, c)| (n.clone(), json!([c.x, c.y, c.w, c.h])))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

/// the free place of this size closest to where it is wanted
fn nearest(places: &Places, want: Cell) -> Option<Cell> {
    let free = |c: &Cell| !places.values().any(|o| c.overlaps(o));
    let far = |c: &Cell| {
        let (dx, dy) = (
            i32::from(c.x) - i32::from(want.x),
            i32::from(c.y) - i32::from(want.y),
        );
        dx * dx + dy * dy
    };
    (0..=ROWS.checked_sub(want.h)?)
        .flat_map(|y| (0..=COLS.saturating_sub(want.w)).map(move |x| (x, y)))
        .map(|(x, y)| cell(x, y, want.w, want.h))
        .filter(free)
        .min_by_key(far)
}

/// the smallest size a thing may have, in cells
pub type Least<'a> = &'a dyn Fn(&str) -> (u8, u8);

/// what a thing needs to show all it says, never under [`min_size`]
fn least_of(least: Least, name: &str) -> (u8, u8) {
    let ((w, h), (mw, mh)) = (least(name), min_size(name));
    (w.clamp(mw, COLS), h.clamp(mh, ROWS))
}

/// `name` takes `to`; those standing there step aside to the nearest free place, smaller
/// (down to `least`) when there is no other way. `None`: they have nowhere to go.
/// Always worked out from the places before the drag, so they come back when it moves on
fn aside(places: &Places, name: &str, to: Cell, least: Least) -> Option<Places> {
    let (mut pushed, mut out): (Vec<_>, Places) = (Vec::new(), Places::new());
    for (n, c) in places.iter().filter(|(n, _)| *n != name) {
        if c.overlaps(&to) {
            pushed.push((n, *c));
        } else {
            out.insert(n.clone(), *c);
        }
    }
    out.insert(name.into(), to);
    let all: Vec<String> = pushed.iter().map(|(n, _)| (*n).clone()).collect();
    let others = out.clone();
    // the biggest is the hardest to place
    pushed.sort_by_key(|(_, c)| std::cmp::Reverse(u16::from(c.w) * u16::from(c.h)));
    for (n, c) in pushed {
        let (mw, mh) = least_of(least, n);
        let mut sizes: Vec<(u8, u8)> = (mw.min(c.w)..=c.w)
            .flat_map(|w| (mh.min(c.h)..=c.h).map(move |h| (w, h)))
            .collect();
        sizes.sort_by_key(|&(w, h)| std::cmp::Reverse(u16::from(w) * u16::from(h)));
        let place = sizes
            .iter()
            .find_map(|&(w, h)| nearest(&out, cell(c.x, c.y, w, h)));
        let Some(place) = place else {
            // no free place for it: it pushes the next one, and so on
            let mut rest = others;
            let to = rest.remove(name)?;
            let fixed = Places::from([(name.to_string(), to)]);
            return shoved(places, fixed, rest, all, least, CHAIN);
        };
        out.insert(n.clone(), place);
    }
    Some(out)
}

/// how long a chain of things pushing each other may get
const CHAIN: u8 = 5;

/// finds places for `pushed`, moving those of `rest` too but none of `fixed`
fn shoved(
    was: &Places,
    fixed: Places,
    rest: Places,
    mut pushed: Vec<String>,
    least: Least,
    left: u8,
) -> Option<Places> {
    pushed.sort_by_key(|n| (was[n].y, was[n].x, n.clone()));
    if pushed.is_empty() {
        let mut out = fixed;
        out.extend(rest);
        return Some(out);
    }
    let left = left.checked_sub(1)?;
    let name = pushed.remove(0);
    let c = was[&name];
    let (mw, mh) = least_of(least, &name);
    let (mw, mh) = (mw.min(c.w), mh.min(c.h));
    let mut sizes = vec![(c.w, c.h), (c.w, mh), (mw, c.h), (mw, mh)];
    sizes.dedup();
    let mut standing = fixed.clone();
    standing.extend(rest.clone());
    let free = sizes
        .iter()
        .find_map(|&(w, h)| nearest(&standing, cell(c.x, c.y, w, h)));
    let mut tries: Vec<Cell> = free.into_iter().collect();
    // else where the fewest cells of others are taken, not far from where it was
    let mut near = Vec::new();
    for &(w, h) in &sizes {
        for (x, y) in (0..=COLS - w).flat_map(|x| (0..=ROWS - h).map(move |y| (x, y))) {
            let to = cell(x, y, w, h);
            if !fixed.values().any(|o| o.overlaps(&to)) {
                let hit = rest.values().filter(|o| o.overlaps(&to)).count();
                near.push((x.abs_diff(c.x) + y.abs_diff(c.y), hit, to));
            }
        }
    }
    near.sort_by_key(|&(far, hit, to)| (far, hit, std::cmp::Reverse(to.w * to.h)));
    tries.extend(near.into_iter().map(|(_, _, to)| to).take(6));
    tries.into_iter().find_map(|to| {
        let (mut fixed, mut rest, mut pushed) = (fixed.clone(), rest.clone(), pushed.clone());
        let hit: Vec<String> = rest
            .iter()
            .filter(|(_, o)| o.overlaps(&to))
            .map(|(n, _)| n.clone())
            .collect();
        for n in &hit {
            rest.remove(n);
        }
        pushed.extend(hit);
        fixed.insert(name.clone(), to);
        shoved(was, fixed, rest, pushed, least, left)
    })
}

/// the screen while `name` is held at `x`, `y` (cells, may be off the grid): it lands there
/// and the others step aside. `None`: they cannot
pub fn moved(places: &Places, name: &str, x: i32, y: i32, least: Least) -> Option<Places> {
    let c = *places.get(name)?;
    let at = |v: i32, max: u8| v.clamp(0, i32::from(max)) as u8;
    let to = cell(at(x, COLS - c.w), at(y, ROWS - c.h), c.w, c.h);
    aside(places, name, to, least)
}

/// the screen while the sides of `name` are pulled by so many cells, `[left, top, right,
/// bottom]`, right and down being positive
pub fn pulled(places: &Places, name: &str, by: [i32; 4], least: Least) -> Option<Places> {
    let c = *places.get(name)?;
    let (mw, mh) = least_of(least, name);
    // one side moves, the other stays; one already smaller than it should be may stay so
    let side = |at: u8, len: u8, min: u8, max: u8, first: i32, last: i32| {
        let (min, a, b) = (i32::from(min.min(len)), i32::from(at), i32::from(at + len));
        let a = (a + first).clamp(0, b - min);
        let b = (b + last).clamp(a + min, i32::from(max));
        (a as u8, (b - a) as u8)
    };
    let (x, w) = side(c.x, c.w, mw, COLS, by[0], by[2]);
    let (y, h) = side(c.y, c.h, mh, ROWS, by[1], by[3]);
    aside(places, name, cell(x, y, w, h), least)
}

/// what is too small for what it says gets the room, the others step aside. When they
/// cannot, it stays as it is
pub fn settled(places: &Places, least: Least) -> Places {
    let mut out = places.clone();
    for name in places.keys() {
        let (c, (w, h)) = (out[name], least_of(least, name));
        if c.w >= w && c.h >= h {
            continue;
        }
        let (w, h) = (w.max(c.w), h.max(c.h));
        let to = cell(c.x.min(COLS - w), c.y.min(ROWS - h), w, h);
        if let Some(next) = aside(&out, name, to, least) {
            out = next;
        }
    }
    out
}

/// where the lines of the grid stand along one side: evenly, moved only as far as what is
/// between them needs. `spans` are `(first cell, cells, px needed)`, `total` the px there
/// are; the space between things counts in both. `false`: not everything has its room, and
/// each gets the same part of what it needs
pub fn lines(spans: &[(u8, u8, f32)], count: u8, total: f32) -> (Vec<f32>, bool) {
    let total = total.max(0.0);
    let part = [1.0, 0.95, 0.9, 0.8, 0.7, 0.6, 0.5, 0.3, 0.0];
    let found = part
        .iter()
        .find_map(|&f| Some((lines_with(spans, usize::from(count), total, f)?, f == 1.0)));
    found.unwrap_or_else(|| (vec![0.0; usize::from(count) + 1], false))
}

fn lines_with(spans: &[(u8, u8, f32)], n: usize, total: f32, part: f32) -> Option<Vec<f32>> {
    let even = total / n as f32;
    // an empty line may give away most of its place, but stays a line
    let thin = even * 0.3;
    let spans: Vec<(usize, usize, f32)> = spans
        .iter()
        .map(|&(at, len, px)| (usize::from(at), usize::from(at + len), px * part))
        .collect();
    // no line can stand lower than `most`: all below it need the rest
    let mut most = vec![total; n + 1];
    for k in (0..n).rev() {
        let of_spans = spans.iter().filter(|s| s.0 == k).map(|s| most[s.1] - s.2);
        most[k] = of_spans.fold(most[k + 1] - thin, f32::min);
    }
    if most[0] < -0.01 {
        return None;
    }
    let mut out = vec![0.0; n + 1];
    for k in 1..=n {
        let of_spans = spans.iter().filter(|s| s.1 == k).map(|s| out[s.0] + s.2);
        let least = of_spans.fold(out[k - 1] + thin, f32::max);
        out[k] = (even * k as f32).min(most[k]).max(least);
    }
    Some(out)
}

/// everything grows, a cell at a time and in turn, into the cells `free` allows
fn grown(places: &Places, free: &dyn Fn(u8, u8) -> bool) -> Places {
    let mut out = places.clone();
    let mut order: Vec<String> = out.keys().cloned().collect();
    order.sort_by_key(|n| (out[n].y, out[n].x));
    loop {
        let mut grew = false;
        for name in &order {
            let c = out[name];
            let sides = [
                (c.y + c.h < ROWS)
                    .then(|| (cell(c.x, c.y + c.h, c.w, 1), cell(c.x, c.y, c.w, c.h + 1))),
                (c.y > 0).then(|| (cell(c.x, c.y - 1, c.w, 1), cell(c.x, c.y - 1, c.w, c.h + 1))),
                (c.x + c.w < COLS)
                    .then(|| (cell(c.x + c.w, c.y, 1, c.h), cell(c.x, c.y, c.w + 1, c.h))),
                (c.x > 0).then(|| (cell(c.x - 1, c.y, 1, c.h), cell(c.x - 1, c.y, c.w + 1, c.h))),
            ];
            let next = sides.into_iter().flatten().find(|(strip, whole)| {
                // a greeting is a line or two, height does nothing for it
                (name != HELLO || whole.h <= c.h.max(3))
                    && !out.values().any(|o| o.overlaps(strip))
                    && (strip.x..strip.x + strip.w)
                        .all(|x| (strip.y..strip.y + strip.h).all(|y| free(x, y)))
            });
            if let Some((_, whole)) = next {
                out.insert(name.clone(), whole);
                grew = true;
            }
        }
        if !grew {
            return out;
        }
    }
}

/// no holes: everything grows into the free room beside it
pub fn tidied(places: &Places) -> Places {
    grown(places, &|_, _| true)
}

/// the screen without what has nothing to show now: its neighbours use the room meanwhile,
/// the holes the person left stay
pub fn without(places: &Places, hidden: &dyn Fn(&str) -> bool) -> Places {
    let (gone, stay): (Places, Places) = places.clone().into_iter().partition(|(n, _)| hidden(n));
    if gone.is_empty() {
        return stay;
    }
    grown(&stay, &|x, y| {
        gone.values().any(|c| c.overlaps(&cell(x, y, 1, 1)))
    })
}

/// how many rows a card takes when nobody measured it
fn usual_rows(name: &str) -> u8 {
    match name {
        "suggest" => 4,
        "last_chat" => 2,
        _ => 3,
    }
}

/// give each of `names` without a place one: beside the right edge first, smaller when
/// there is no room
fn add(places: &mut Places, names: &[String], rows: &dyn Fn(&str) -> u8) -> Vec<String> {
    let mut no_room = Vec::new();
    for name in names {
        if places.contains_key(name) {
            continue;
        }
        let h = rows(name).clamp(2, ROWS);
        let sizes: &[(u8, u8)] = match name.as_str() {
            ORB => &[(7, 10), (6, 8), (5, 6), (4, 5), (3, 4)],
            HELLO => &[(7, 2), (5, 2), (4, 2), (3, 2), (2, 2)],
            _ => &[(5, h), (4, h), (3, h), (5, 2), (4, 2), (3, 2), (2, 2)],
        };
        let x = |w: u8| match name.as_str() {
            ORB | HELLO => 0,
            _ => COLS - w,
        };
        let found = sizes
            .iter()
            .find_map(|&(w, h)| nearest(places, cell(x(w), 0, w, h)));
        match found {
            Some(c) => {
                places.insert(name.clone(), c);
            }
            None => no_room.push(name.clone()),
        }
    }
    no_room
}

/// what stands on the grid, in the order of `home.cards`
pub fn names(look: &Look) -> Vec<String> {
    let cards = look.cards.iter().filter(|c| **c != Card::Link);
    [HELLO.to_string(), ORB.to_string()]
        .into_iter()
        .chain(cards.map(|c| c.as_str().into_owned()))
        .collect()
}

/// the two columns of the usual home screen as places: the greeting over the voice button,
/// the cards in a column beside them; what does not fit there goes under the button.
/// `rows`: how tall a card is; all are cut shorter when there are many
pub fn from_columns(look: &Look, rows: &dyn Fn(&str) -> u8) -> Arranged {
    let tries = (2..=6)
        .rev()
        .map(|tallest| columns(look, &|n| rows(n).clamp(2, tallest)));
    let mut last = Arranged::default();
    for a in tries {
        last = a;
        if last.no_room.is_empty() {
            break;
        }
    }
    last
}

fn columns(look: &Look, rows: &dyn Fn(&str) -> u8) -> Arranged {
    let names = names(look);
    let mut places = Places::new();
    let (mut y, mut left) = (0, Vec::new());
    for name in &names[2..] {
        let h = rows(name);
        if y + h <= ROWS {
            places.insert(name.clone(), cell(7, y, 5, h));
            y += h;
        } else {
            left.push(name);
        }
    }
    let mut bottom = ROWS;
    for pair in left.chunks(2) {
        let h = pair.iter().map(|n| rows(n)).max().unwrap_or(2).min(3);
        // the greeting and the smallest voice button stay
        if bottom < h + 6 {
            break;
        }
        bottom -= h;
        for (i, name) in pair.iter().enumerate() {
            let (x, w) = match (pair.len(), i) {
                (1, _) => (0, 7),
                (_, 0) => (0, 4),
                _ => (4, 3),
            };
            places.insert((*name).clone(), cell(x, bottom, w, h));
        }
    }
    places.insert(HELLO.into(), cell(0, 0, 7, 2));
    places.insert(ORB.into(), cell(0, 2, 7, bottom - 2));
    let no_room = add(&mut places, &names, rows);
    if look.today == TodaySide::Left {
        for c in places.values_mut() {
            c.x = COLS - c.x - c.w;
        }
    }
    Arranged { places, no_room }
}

/// the free home screen of `look`: the saved places, and room found for what has none yet
/// (a new widget). The window and the assistant see the same
pub fn arranged(look: &Look) -> Arranged {
    if look.places.is_empty() {
        return from_columns(look, &usual_rows);
    }
    let names = names(look);
    let mut places = look.places.clone();
    // the place of a widget that is gone is free again
    places.retain(|n, _| names.contains(n));
    let no_room = add(&mut places, &names, &usual_rows);
    Arranged { places, no_room }
}

/// the grid as text, a letter for each thing, a dot for a free cell, and what the letters
/// mean: how the assistant sees the screen
pub fn map(places: &Places) -> (Vec<String>, BTreeMap<String, String>) {
    let mut grid = vec![vec!['.'; COLS.into()]; ROWS.into()];
    let mut legend = BTreeMap::new();
    for ((name, c), letter) in places.iter().zip('A'..='Z') {
        legend.insert(letter.to_string(), name.clone());
        for row in &mut grid[c.y.into()..(c.y + c.h).into()] {
            row[c.x.into()..(c.x + c.w).into()].fill(letter);
        }
    }
    let rows = grid.into_iter().map(|r| r.into_iter().collect()).collect();
    (rows, legend)
}

/// the biggest free places, at most three, none inside another
pub fn free(places: &Places) -> Vec<Cell> {
    let mut all: Vec<Cell> = Vec::new();
    for (x, y) in (0..ROWS).flat_map(|y| (0..COLS).map(move |x| (x, y))) {
        for (w, h) in (2..=COLS - x).flat_map(|w| (2..=ROWS - y).map(move |h| (w, h))) {
            let c = cell(x, y, w, h);
            if !places.values().any(|o| c.overlaps(o)) {
                all.push(c);
            }
        }
    }
    all.sort_by_key(|c| std::cmp::Reverse(u16::from(c.w) * u16::from(c.h)));
    let mut out: Vec<Cell> = Vec::new();
    for c in all {
        if out.len() < 3 && !out.iter().any(|o| o.overlaps(&c)) {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look(blocks: usize) -> Look {
        let mut l = Look::default();
        let own = (0..blocks).map(|i| Card::Block(format!("b{i}")));
        l.cards = own.chain(l.cards.clone()).collect();
        l
    }

    fn sound(a: &Arranged) {
        assert_eq!(clash(&a.places), None, "{:?}", map(&a.places).0);
        for (n, c) in &a.places {
            c.check(n).unwrap();
        }
    }

    #[test]
    fn rules_are_checked() {
        let p = |v| parse(&v);
        assert!(p(json!({"orb": [0, 0, 6, 6], "block:clock": [6, 0, 3, 2]})).is_ok());
        for (bad, why) in [
            (
                json!({"orb": [0, 0, 6, 6], "hello": [5, 5, 3, 2]}),
                "each other",
            ),
            (json!({"orb": [8, 0, 6, 6]}), "within"),
            (json!({"orb": [0, 0, 2, 2]}), "smallest"),
            (json!({"orb": [250, 0, 250, 6]}), "within"),
            (json!({"clock": [0, 0, 3, 2]}), "block:<id>"),
            (json!({"link": [0, 0, 3, 2]}), "link"),
            (json!({"orb": [0, -1, 6, 6]}), "whole numbers"),
            (json!([1]), "object"),
        ] {
            let e = p(bad).unwrap_err();
            assert!(e.contains(why), "{e}");
        }
        let hand = json!({"hello": [0, 0, 6, 2], "orb": [0, 0, 6, 6], "reply": [6, 0, 3, 2]});
        let (kept, bad) = parse_lenient(&hand);
        assert_eq!((kept.len(), bad.len()), (2, 1));
        assert_eq!(parse(&to_json(&kept)).unwrap(), kept);
    }

    const ANY: Least = &|_| (0, 0);

    fn apart(p: &Places) {
        assert_eq!(clash(p), None, "{:?}", map(p).0);
        p.iter().for_each(|(n, c)| c.check(n).unwrap());
    }

    #[test]
    fn others_step_aside_and_come_back() {
        let p =
            parse(&json!({"orb": [0, 0, 6, 6], "reply": [6, 0, 3, 2], "suggest": [6, 2, 3, 2]}))
                .unwrap();
        // free there: nobody moves
        let m = moved(&p, "reply", 8, 8, ANY).unwrap();
        assert_eq!((m["reply"], m["suggest"]), (cell(8, 8, 3, 2), p["suggest"]));
        // on another: it takes the nearest free place
        let m = moved(&p, "reply", 6, 2, ANY).unwrap();
        assert_eq!(
            (m["reply"], m["suggest"]),
            (cell(6, 2, 3, 2), cell(6, 0, 3, 2))
        );
        // the same drag goes on elsewhere: it is back
        assert_eq!(
            moved(&p, "reply", 6, 6, ANY).unwrap()["suggest"],
            p["suggest"]
        );
        // even the big button does
        let m = moved(&p, "reply", 0, 0, ANY).unwrap();
        apart(&m);
        assert_eq!(
            (m["reply"], m["orb"].w, m["orb"].h),
            (cell(0, 0, 3, 2), 6, 6)
        );
        // off the screen: at the border
        assert_eq!(
            moved(&p, "reply", 40, -9, ANY).unwrap()["reply"],
            cell(9, 0, 3, 2)
        );
        assert_eq!(moved(&p, "nobody", 0, 0, ANY), None);
    }

    #[test]
    fn on_a_full_screen_they_shrink_or_stay() {
        let p = parse(&json!({"orb": [0, 0, 12, 10], "reply": [0, 10, 12, 2]})).unwrap();
        let m = moved(&p, "reply", 0, 0, ANY).unwrap();
        apart(&m);
        assert_eq!(m["orb"], cell(0, 2, 12, 10));
        let m = moved(&p, "reply", 0, 5, ANY).unwrap();
        apart(&m);
        // not under what it needs
        assert_eq!(moved(&p, "reply", 0, 5, &|_| (12, 8)), None);
    }

    #[test]
    fn every_side_can_be_pulled() {
        let p = parse(&json!({"orb": [6, 0, 6, 6], "reply": [3, 3, 3, 3]})).unwrap();
        let c = |by, least| pulled(&p, "reply", by, least).map(|m| m["reply"]);
        assert_eq!(c([-2, 0, 0, 0], ANY), Some(cell(1, 3, 5, 3)));
        assert_eq!(c([0, -9, 0, 1], ANY), Some(cell(3, 0, 3, 7)));
        assert_eq!(c([0, 0, 0, 99], ANY), Some(cell(3, 3, 3, 9)));
        // the other side stays when it gets too small
        assert_eq!(c([9, 9, 0, 0], ANY), Some(cell(4, 4, 2, 2)));
        assert_eq!(c([0, 0, -9, -9], &|_| (3, 3)), Some(p["reply"]));
        // into the button: the button steps aside
        let m = pulled(&p, "reply", [0, 0, 2, 0], ANY).unwrap();
        apart(&m);
        assert_eq!(m["reply"], cell(3, 3, 5, 3));
    }

    #[test]
    fn what_is_cut_off_gets_its_room() {
        let p =
            parse(&json!({"orb": [0, 0, 6, 6], "suggest": [6, 0, 4, 2], "reply": [6, 2, 4, 2]}))
                .unwrap();
        let least: Least = &|n| if n == "suggest" { (3, 4) } else { (2, 2) };
        let s = settled(&p, least);
        apart(&s);
        assert_eq!((s["suggest"], s["orb"]), (cell(6, 0, 4, 4), p["orb"]));
        assert_eq!(settled(&s, least), s, "it settles once");
        assert_eq!(settled(&p, ANY), p);
    }

    #[test]
    fn holes_are_filled_evenly() {
        let p = parse(
            &json!({"orb": [0, 2, 3, 4], "hello": [0, 0, 6, 2], "reply": [7, 2, 5, 3],
            "suggest": [3, 2, 4, 5], "block:tasks": [7, 10, 5, 2], "block:clock": [6, 0, 6, 2]}),
        )
        .unwrap();
        let t = tidied(&p);
        apart(&t);
        assert!(free(&t).is_empty(), "{:?}", map(&t).0);
        // only the room of what is hidden is given away
        let w = without(&p, &|n| n == "reply");
        apart(&w);
        assert!(!w.contains_key("reply"));
        assert_eq!((w["orb"], w["block:tasks"]), (p["orb"], p["block:tasks"]));
        assert_eq!(without(&p, &|_| false), p);
    }

    #[test]
    fn any_number_of_widgets_stands_apart() {
        for n in 0..=8 {
            for today in [TodaySide::Right, TodaySide::Left] {
                let l = Look { today, ..look(n) };
                let a = arranged(&l);
                sound(&a);
                assert_eq!(a.places.len() + a.no_room.len(), names(&l).len());
                assert_eq!(a.no_room, Vec::<String>::new(), "{n} widgets");
                // tall cards as well
                sound(&from_columns(&l, &|_| 5));
            }
        }
    }

    #[test]
    fn a_new_widget_gets_free_room_and_a_removed_one_gives_it_back() {
        let mut l = look(1);
        l.places = arranged(&l).places;
        let before = l.places.clone();
        l.cards.push(Card::Block("new".into()));
        l.cards.retain(|c| *c != Card::Suggest);
        let a = arranged(&l);
        sound(&a);
        assert!(a.places.contains_key("block:new") && !a.places.contains_key("suggest"));
        assert_eq!(a.places["orb"], before["orb"]);
    }

    #[test]
    fn no_room_is_said() {
        let mut l = look(1);
        l.cards.truncate(1);
        l.places = parse(&json!({"orb": [0, 0, 12, 10], "hello": [0, 10, 12, 2]})).unwrap();
        assert_eq!(arranged(&l).no_room, ["block:b0"]);
        assert!(free(&l.places).is_empty());
    }

    #[test]
    fn the_map_shows_who_is_where() {
        let p = parse(&json!({"orb": [0, 0, 3, 12], "hello": [3, 0, 9, 2]})).unwrap();
        let (rows, legend) = map(&p);
        assert_eq!(rows.len(), 12);
        assert_eq!((&*rows[0], &*rows[2]), ("BBBAAAAAAAAA", "BBB........."));
        assert_eq!(legend["B"], "orb");
        assert_eq!(free(&p), [cell(3, 2, 9, 10)]);
    }

    #[test]
    fn on_a_full_screen_room_comes_from_the_one_that_has_it() {
        // a column of four: the last needs a row more, only the first has one to spare
        let mut all = Places::new();
        for (i, n) in ["a", "b", "c", "d"].iter().enumerate() {
            all.insert(format!("block:{n}"), cell(7, 3 * i as u8, 5, 3));
        }
        all.insert(ORB.into(), cell(0, 0, 7, 12));
        let least = |n: &str| match n {
            "block:d" => (2, 4),
            "block:a" => (2, 2),
            ORB => (7, 12),
            _ => (5, 3),
        };
        let out = settled(&all, &least);
        assert_eq!(out["block:d"], cell(7, 8, 5, 4));
        assert_eq!(out["block:a"], cell(7, 0, 5, 2));
        apart(&out);
    }

    #[test]
    fn a_full_screen_is_worked_out_quickly() {
        // nobody can give way: it is said at once, not searched for
        let mut all = Places::new();
        for i in 0..24u8 {
            all.insert(format!("block:{i}"), cell(i % 6 * 2, i / 6 * 3, 2, 3));
        }
        let least = |n: &str| if n == "block:7" { (4, 6) } else { (2, 3) };
        let at = std::time::Instant::now();
        assert_eq!(settled(&all, &least), all);
        assert!(at.elapsed().as_millis() < 1500, "{:?}", at.elapsed());
    }

    #[test]
    fn lines_move_only_as_far_as_needed() {
        // enough room everywhere: even
        let (even, fits) = lines(&[(0, 3, 100.0), (9, 3, 150.0)], 12, 600.0);
        assert!(fits && (0..=12).all(|k| (even[k] - 50.0 * k as f32).abs() < 0.01));
        // the last needs more: the one above gives it, the first line stays
        let spans = [
            (0, 3, 100.0),
            (3, 3, 100.0),
            (6, 3, 150.0),
            (9, 3, 190.0),
            // beside them, over the same lines
            (4, 8, 380.0),
        ];
        let (l, fits) = lines(&spans, 12, 600.0);
        assert!(fits);
        for (at, len, px) in spans {
            let got = l[usize::from(at + len)] - l[usize::from(at)];
            assert!(got >= px - 0.01, "{at}: {got} of {px}");
        }
        assert!((l[3] - 150.0).abs() < 0.01 && (l[12] - 600.0).abs() < 0.01);
        assert!(l.windows(2).all(|w| w[1] > w[0]));
        // a window with no room at all still has its lines
        assert_eq!(lines(&[(0, 6, 5.0)], 12, -40.0).0.len(), 13);
        // no room for all: said, and nobody is left with nothing
        let (l, fits) = lines(&[(0, 6, 500.0), (6, 6, 500.0)], 12, 600.0);
        assert!(!fits && l[6] >= 290.0 && l[12] - l[6] >= 290.0);
    }
}
