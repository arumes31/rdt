//! Line differences between two versions of a text (Myers), with a few unchanged lines around them.

use serde::Serialize;

const CONTEXT: usize = 3;
/// Beyond this many differences the search is not worth its memory: the rest counts as replaced.
const MAX_EDITS: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Same,
    Removed,
    Added,
}

/// One line of the result: the kind and the line numbers, counted from 0, in the old and new text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Line {
    pub kind: Kind,
    pub old: usize,
    pub new: usize,
}

/// Blocks of changes, each with its context.
pub fn hunks(old: &[&str], new: &[&str]) -> Vec<Vec<Line>> {
    let all = lines(old, new);
    let mut out: Vec<Vec<Line>> = Vec::new();
    let mut end = 0; // First line that is in no block yet.
    for (at, _) in all.iter().enumerate().filter(|(_, line)| line.kind != Kind::Same) {
        let from = at.saturating_sub(CONTEXT).max(end);
        let to = (at + 1 + CONTEXT).min(all.len());
        match out.last_mut() {
            Some(block) if from <= end && end > 0 => block.extend(&all[end..to.max(end)]),
            _ => out.push(all[from..to].to_vec()),
        }
        end = to.max(end);
    }
    out
}

fn lines(old: &[&str], new: &[&str]) -> Vec<Line> {
    let head = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let tail = old[head..]
        .iter()
        .rev()
        .zip(new[head..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (a, b) = (&old[head..old.len() - tail], &new[head..new.len() - tail]);
    let same = |old: usize, new: usize| Line {
        kind: Kind::Same,
        old,
        new,
    };
    let mut out: Vec<Line> = (0..head).map(|i| same(i, i)).collect();
    out.extend(middle(a, b).into_iter().map(|line| Line {
        kind: line.kind,
        old: line.old + head,
        new: line.new + head,
    }));
    out.extend((0..tail).map(|i| same(old.len() - tail + i, new.len() - tail + i)));
    out
}

fn middle(a: &[&str], b: &[&str]) -> Vec<Line> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    let limit = (a.len() + b.len()).min(MAX_EDITS) as isize;
    // Furthest position in `a` per diagonal, one copy per number of edits, to walk back afterwards.
    let mut reach = vec![0isize; 2 * limit as usize + 2];
    let slot = |k: isize| (k + limit) as usize;
    let mut trace: Vec<Vec<isize>> = Vec::new();
    let mut found = false;
    'search: for d in 0..=limit {
        // Only the diagonals of this round: the whole array would take limit² numbers.
        let low = slot(-d).saturating_sub(1);
        trace.push(reach[low..=slot(d) + 1].to_vec());
        for k in (-d..=d).step_by(2) {
            let down = k == -d || (k != d && reach[slot(k - 1)] < reach[slot(k + 1)]);
            let mut x = if down {
                reach[slot(k + 1)]
            } else {
                reach[slot(k - 1)] + 1
            };
            while x < n && x - k < m && a[x as usize] == b[(x - k) as usize] {
                x += 1;
            }
            reach[slot(k)] = x;
            if x >= n && x - k >= m {
                found = true;
                break 'search;
            }
        }
    }
    let mut out = Vec::new();
    if !found {
        out.extend((0..a.len()).map(|old| Line {
            kind: Kind::Removed,
            old,
            new: 0,
        }));
        out.extend((0..b.len()).map(|new| Line {
            kind: Kind::Added,
            old: a.len(),
            new,
        }));
        return out;
    }
    let (mut x, mut y) = (n, m);
    for (d, row) in trace.iter().enumerate().rev() {
        let d = d as isize;
        let low = slot(-d).saturating_sub(1) as isize;
        let at = |k: isize| row[(slot(k) as isize - low) as usize];
        let k = x - y;
        let down = k == -d || (k != d && at(k - 1) < at(k + 1));
        let before = if down { k + 1 } else { k - 1 };
        let (from_x, from_y) = if d == 0 {
            (0, 0)
        } else {
            (at(before), at(before) - before)
        };
        while x > from_x && y > from_y {
            (x, y) = (x - 1, y - 1);
            out.push(Line {
                kind: Kind::Same,
                old: x as usize,
                new: y as usize,
            });
        }
        if d == 0 {
            break;
        }
        let kind = if down { Kind::Added } else { Kind::Removed };
        (x, y) = (from_x, from_y);
        out.push(Line {
            kind,
            old: x as usize,
            new: y as usize,
        });
    }
    out.reverse();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(text: &str) -> Vec<&str> {
        text.split_whitespace().collect()
    }

    /// Both texts must come back out of the lines, whatever the search did.
    fn check(old: &str, new: &str) -> usize {
        let (a, b) = (split(old), split(new));
        let all = lines(&a, &b);
        let side = |skip: Kind, pick: fn(&Line) -> usize| -> Vec<usize> {
            all.iter().filter(|l| l.kind != skip).map(pick).collect()
        };
        assert_eq!(side(Kind::Added, |l| l.old), (0..a.len()).collect::<Vec<_>>());
        assert_eq!(side(Kind::Removed, |l| l.new), (0..b.len()).collect::<Vec<_>>());
        for line in all.iter().filter(|l| l.kind == Kind::Same) {
            assert_eq!(a[line.old], b[line.new]);
        }
        all.iter().filter(|l| l.kind != Kind::Same).count()
    }

    #[test]
    fn finds_the_shortest_edit() {
        assert_eq!(check("a b c", "a b c"), 0);
        assert_eq!(check("", "a b"), 2);
        assert_eq!(check("a b", ""), 2);
        assert_eq!(check("a b c a b b a", "c b a b a c"), 5);
        assert_eq!(check("a b c d", "a x c d"), 2);
        assert_eq!(check("x y z", "a b c d"), 7);
    }

    #[test]
    fn far_apart_texts_are_replaced_instead_of_searched() {
        let make = |sign: &str| (0..1500).map(|i| format!("{sign}{i}")).collect::<Vec<_>>().join(" ");
        assert_eq!(
            check(&format!("s {} e", make("a")), &format!("s {} e", make("b"))),
            3000
        );
    }

    #[test]
    fn blocks_keep_context_and_merge_when_they_touch() {
        let old: Vec<String> = (0..40).map(|i| i.to_string()).collect();
        let mut new = old.clone();
        new[5] = "x".into();
        new[9] = "y".into();
        new[30] = "z".into();
        let (a, b): (Vec<&str>, Vec<&str>) = (
            old.iter().map(String::as_str).collect(),
            new.iter().map(String::as_str).collect(),
        );
        let blocks = hunks(&a, &b);
        assert_eq!(blocks.len(), 2);
        assert_eq!((blocks[0][0].old, blocks[0].last().unwrap().old), (2, 12));
        assert_eq!(blocks[1].len(), 3 + 2 + 3);
        assert!(hunks(&a, &a).is_empty());
        let empty: [&str; 0] = [];
        assert_eq!(hunks(&empty, &a[..2])[0].len(), 2);
    }
}
