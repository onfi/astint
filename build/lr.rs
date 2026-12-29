//! Builds the tables that let `src/lex/strict.rs` read a file from left to right, once.
//!
//! They are LALR(1), except that a conflict is not a problem: all of its actions are kept, and followed side by side.
//! What can be empty is left out where it is used, so that no rule is ever empty.

use crate::ebnf::Ast;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write;

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
enum Symbol {
    Terminal(usize),
    Rule(usize),
}

type Alternatives = Vec<Vec<Symbol>>;

struct Builder<'a> {
    terminal: &'a dyn Fn(&Ast) -> Option<usize>,
    names: HashMap<&'a str, usize>,
    nullable: Vec<bool>,
    /// Per rule. The first ones are those of the grammar, then come helpers for lists and choices
    rules: Vec<Alternatives>,
    helpers: HashMap<(bool, Alternatives), usize>,
}

/// What an action means, as in `strict.rs`
const REDUCE: usize = 0x8000;
const LIST: usize = 0xC000;

/// Optional parts in one sequence before its rest becomes a rule of its own, as each doubles the alternatives
const OPTIONAL: usize = 5;

impl Builder<'_> {
    fn empty(&self, a: &Ast) -> bool {
        match a {
            Ast::Name(n) => self.names.get(n.as_str()).is_some_and(|&i| self.nullable[i]),
            Ast::Sequence(s) => s.iter().all(|a| self.empty(a)),
            Ast::Choice(c) => c.iter().any(|a| self.empty(a)),
            Ast::Repeat { of, required, .. } => !required || self.empty(of),
            _ => false,
        }
    }

    fn helper(&mut self, list: bool, all: Alternatives) -> usize {
        let all = distinct(all);
        let key = (list, all);
        if let Some(&i) = self.helpers.get(&key) {
            return i;
        }
        let i = self.rules.len();
        let mut rules = key.1.clone();
        if list {
            rules.extend(key.1.iter().map(|a| [vec![Symbol::Rule(i)], a.clone()].concat()));
        }
        self.rules.push(rules);
        self.helpers.insert(key, i);
        i
    }

    /// Everything something stands for, without anything empty in it. Whether it can be empty is up to `empty`.
    fn expand(&mut self, a: &Ast) -> Alternatives {
        if let Some(t) = (self.terminal)(a) {
            return vec![vec![Symbol::Terminal(t)]];
        }
        match a {
            Ast::Name(n) => vec![vec![Symbol::Rule(self.names[n.as_str()])]],
            Ast::Choice(c) => c.iter().flat_map(|a| self.expand(a)).collect(),
            Ast::Repeat { of, many: false, .. } => self.expand(of),
            Ast::Repeat { of, .. } => {
                let all = self.expand(of);
                vec![vec![Symbol::Rule(self.helper(true, all))]]
            }
            Ast::Sequence(s) => self.sequence(s),
            _ => unreachable!("only tokens have these"),
        }
    }

    fn sequence(&mut self, s: &[Ast]) -> Alternatives {
        let mut out: Alternatives = vec![vec![]];
        let mut optional = 0;
        for (i, a) in s.iter().enumerate() {
            let empty = self.empty(a);
            optional += empty as usize;
            let (mut all, rest) = if optional > OPTIONAL && i + 1 < s.len() {
                (self.sequence(&s[i..]), true)
            } else {
                (self.expand(a), false)
            };
            let empty = if rest { s[i..].iter().all(|a| self.empty(a)) } else { empty };
            if all.len() > 1 && s.len() > 1 {
                all = vec![vec![Symbol::Rule(self.helper(false, all))]];
            }
            // What comes first is preferred, and having something to not having it
            let mut next = vec![];
            for o in out {
                next.extend(all.iter().map(|a| [o.clone(), a.clone()].concat()));
                if empty {
                    next.push(o);
                }
            }
            out = next;
            if rest {
                break;
            }
        }
        out.retain(|o| !o.is_empty());
        out
    }
}

/// Without repetitions, but in the same order.
fn distinct(all: Alternatives) -> Alternatives {
    let mut seen = HashSet::new();
    all.into_iter().filter(|a| seen.insert(a.clone())).collect()
}

/// The code of the tables. `rules` holds the syntax, with `file` first, and `tokens` the numbers of those rules.
/// The terminals are the texts, then the tokens, then the end of the file.
pub fn build(name: &str, rules: &[(usize, &str, &Ast)], tokens: &[usize], first_token: usize, terminal: &dyn Fn(&Ast) -> Option<usize>) -> Result<String, String> {
    let terminals = first_token + tokens.len() + 1;
    if tokens.len() > 64 {
        return Err("more than 64 tokens".into());
    }
    let mut b = Builder {
        terminal,
        names: rules.iter().enumerate().map(|(i, r)| (r.1, i)).collect(),
        nullable: vec![false; rules.len()],
        rules: vec![vec![]; rules.len()],
        helpers: HashMap::new(),
    };
    while let Some(i) = (0..rules.len()).find(|&i| !b.nullable[i] && b.empty(rules[i].2)) {
        b.nullable[i] = true;
    }
    for (i, r) in rules.iter().enumerate() {
        b.rules[i] = b.expand(r.2);
    }
    if b.nullable[0] {
        return Err("`file` can be empty, so it has to finish with `End`".into());
    }
    let count = b.rules.len();
    let mut productions: Vec<(usize, Vec<Symbol>)> = Vec::new();
    let mut of: Vec<Vec<usize>> = vec![vec![]; count];
    for (i, all) in b.rules.iter_mut().enumerate() {
        for a in distinct(std::mem::take(all)).into_iter().filter(|a| a[..] != [Symbol::Rule(i)]) {
            of[i].push(productions.len());
            productions.push((i, a));
        }
    }

    // A rule that can be nothing but itself would have any number of trees
    let only = |r: usize| of[r].iter().filter_map(|&p| if let [Symbol::Rule(n)] = productions[p].1[..] { Some(n) } else { None });
    for (i, r) in rules.iter().enumerate() {
        let mut seen: Vec<usize> = only(i).collect();
        let mut at = 0;
        while at < seen.len() {
            let more: Vec<usize> = only(seen[at]).filter(|r| !seen.contains(r)).collect();
            seen.extend(more);
            at += 1;
        }
        if seen.contains(&i) {
            return Err(format!("`{}` can be nothing but itself", r.1));
        }
    }

    // LR(0): which positions in which productions are possible together
    let mut closures: Vec<Vec<usize>> = Vec::new();
    for i in 0..count {
        let mut seen = vec![i];
        let mut at = 0;
        while at < seen.len() {
            for &p in &of[seen[at]] {
                if let Symbol::Rule(r) = productions[p].1[0]
                    && !seen.contains(&r)
                {
                    seen.push(r);
                }
            }
            at += 1;
        }
        closures.push(seen);
    }
    type Item = (usize, usize);
    let mut states: Vec<Vec<Item>> = vec![vec![]];
    let mut index: HashMap<Vec<Item>, usize> = HashMap::new();
    let mut moves: Vec<BTreeMap<Symbol, usize>> = Vec::new();
    let mut at = 0;
    while at < states.len() {
        let mut next: BTreeMap<Symbol, Vec<Item>> = BTreeMap::new();
        let mut open = vec![false; count];
        let mut start = |r: usize| closures[r].iter().for_each(|&c| open[c] = true);
        if at == 0 {
            start(0);
            // After the whole file, nothing is left to do
            next.insert(Symbol::Rule(0), vec![]);
        }
        for &(p, i) in &states[at] {
            if let Some(&s) = productions[p].1.get(i) {
                next.entry(s).or_default().push((p, i + 1));
                if let Symbol::Rule(r) = s {
                    start(r);
                }
            }
        }
        for p in (0..count).filter(|&r| open[r]).flat_map(|r| &of[r]) {
            next.entry(productions[*p].1[0]).or_default().push((*p, 1));
        }
        let mut to = BTreeMap::new();
        for (s, mut items) in next {
            items.sort();
            items.dedup();
            let n = *index.entry(items).or_insert_with_key(|k| {
                states.push(k.clone());
                states.len() - 1
            });
            to.insert(s, n);
        }
        moves.push(to);
        at += 1;
    }

    // What can follow a rule in a state, after DeRemer and Pennello. It is simple as nothing is empty
    let words = terminals.div_ceil(64);
    let mut edges: Vec<(usize, usize)> = Vec::new();
    let mut edge: HashMap<(usize, usize), usize> = HashMap::new();
    for (s, m) in moves.iter().enumerate() {
        for x in m.keys() {
            if let Symbol::Rule(r) = x {
                edge.insert((s, *r), edges.len());
                edges.push((s, *r));
            }
        }
    }
    let mut follow: Vec<Vec<u64>> = edges
        .iter()
        .map(|&(s, r)| {
            let mut f = vec![0u64; words];
            for x in moves[moves[s][&Symbol::Rule(r)]].keys() {
                if let Symbol::Terminal(t) = x {
                    f[t / 64] |= 1 << (t % 64);
                }
            }
            f
        })
        .collect();
    follow[edge[&(0, 0)]][(terminals - 1) / 64] |= 1 << ((terminals - 1) % 64);
    // From a rule to those it is the end of
    let mut gives: Vec<Vec<usize>> = vec![vec![]; edges.len()];
    let mut reductions: HashMap<(usize, usize), Vec<usize>> = HashMap::new();
    for (e, &(s, r)) in edges.iter().enumerate() {
        for &p in &of[r] {
            let mut at = s;
            for (i, x) in productions[p].1.iter().enumerate() {
                if let Symbol::Rule(last) = x
                    && i + 1 == productions[p].1.len()
                {
                    gives[e].push(edge[&(at, *last)]);
                }
                at = moves[at][x];
            }
            reductions.entry((at, p)).or_default().push(e);
        }
    }
    let mut todo: Vec<usize> = (0..edges.len()).collect();
    while let Some(e) = todo.pop() {
        let f = follow[e].clone();
        for &g in &gives[e] {
            let mut changed = false;
            for (a, b) in follow[g].iter_mut().zip(&f) {
                changed |= *a | b != *a;
                *a |= b;
            }
            if changed {
                todo.push(g);
            }
        }
    }

    let mut lists: Vec<(usize, Vec<usize>)> = vec![];
    let mut known: HashMap<(usize, Vec<usize>), usize> = HashMap::new();
    let mut table = vec![vec![(0usize, Vec::<usize>::new()); terminals]; states.len()];
    for (s, m) in moves.iter().enumerate() {
        for (x, &to) in m {
            if let Symbol::Terminal(t) = x {
                table[s][*t].0 = to;
            }
        }
    }
    let mut sorted: Vec<_> = reductions.into_iter().collect();
    sorted.sort();
    for ((s, p), from) in sorted {
        for t in 0..terminals {
            if from.iter().any(|&e| follow[e][t / 64] >> (t % 64) & 1 == 1) {
                table[s][t].1.push(p);
            }
        }
    }
    // Many states share their rows
    let mut rows: Vec<Vec<usize>> = Vec::new();
    let mut row_index: HashMap<Vec<usize>, usize> = HashMap::new();
    let mut row_of = Vec::new();
    let mut relevant = Vec::new();
    for r in table {
        relevant.push((first_token..terminals - 1).filter(|&t| r[t] != (0, vec![])).map(|t| t - first_token).collect::<Vec<_>>());
        let row: Vec<usize> = r
            .into_iter()
            .map(|a| {
                match (a.0, &a.1[..]) {
                    (shift, []) => shift,
                    (0, [p]) => REDUCE + p,
                    _ => LIST + *known.entry(a).or_insert_with_key(|k| {
                        lists.push(k.clone());
                        lists.len() - 1
                    }),
                }
            })
            .collect();
        row_of.push(*row_index.entry(row).or_insert_with_key(|r| {
            rows.push(r.clone());
            rows.len() - 1
        }));
    }
    // States that lead to the same places share a row as well. A 0 can also be anything, so most rows fit into another
    let mut places = vec![vec![0usize; count]; states.len()];
    edges.iter().for_each(|&(s, r)| places[s][r] = moves[s][&Symbol::Rule(r)]);
    let mut goto_rows: Vec<Vec<usize>> = Vec::new();
    let mut goto_of = Vec::new();
    for p in places {
        let fits = |r: &Vec<usize>| r.iter().zip(&p).all(|(a, b)| a == b || *a == 0 || *b == 0);
        let i = goto_rows.iter().position(fits).unwrap_or_else(|| {
            goto_rows.push(vec![0; count]);
            goto_rows.len() - 1
        });
        goto_rows[i].iter_mut().zip(p).for_each(|(a, b)| *a = (*a).max(b));
        goto_of.push(i);
    }
    if productions.len() >= LIST - REDUCE || states.len() >= REDUCE || lists.len() >= LIST - REDUCE {
        return Err("too large".into());
    }

    // For messages: what comes next in each state, by its name if it has one, and what that can start with
    let mut firsts = vec![0u64; count * words];
    for (r, all) in closures.iter().enumerate() {
        for p in all.iter().flat_map(|&c| &of[c]) {
            if let Symbol::Terminal(t) = productions[*p].1[0] {
                firsts[r * words + t / 64] |= 1 << (t % 64);
            }
        }
    }
    let mut wants: Vec<Vec<usize>> = Vec::new();
    let mut want_of = Vec::new();
    for (s, items) in states.iter().enumerate() {
        let start = of[0].iter().filter(|_| s == 0).map(|&p| productions[p].1[0]);
        let mut next: Vec<Symbol> = start.chain(items.iter().filter_map(|&(p, i)| productions[p].1.get(i).copied())).collect();
        let mut at = 0;
        while at < next.len() {
            if let Symbol::Rule(r) = next[at]
                && r >= rules.len()
            {
                let more: Vec<Symbol> = of[r].iter().map(|&p| productions[p].1[0]).filter(|x| !next.contains(x)).collect();
                next.extend(more);
            }
            at += 1;
        }
        let mut names: Vec<usize> = next.into_iter().filter_map(|x| match x {
            Symbol::Terminal(t) => Some(t),
            Symbol::Rule(r) => (r < rules.len()).then_some(REDUCE + r),
        }).collect();
        let mut seen = HashSet::new();
        names.retain(|&n| seen.insert(n));
        want_of.push(wants.iter().position(|w| *w == names).unwrap_or_else(|| {
            wants.push(names);
            wants.len() - 1
        }));
    }
    let list = |l: &[Vec<usize>]| l.iter().map(|t| format!("&{t:?}")).collect::<Vec<_>>().join(", ");
    let mut code = String::new();
    let _ = writeln!(code, "static {}_TABLES: Tables = Tables {{", name.to_uppercase());
    let layout = tokens.iter().any(|&t| t > u16::MAX as usize - 3);
    let _ = writeln!(code, "    layout: {layout}, terminals: {terminals}, first_token: {first_token}, tokens: &{tokens:?}, accept: {},", moves[0][&Symbol::Rule(0)]);
    let _ = writeln!(code, "    rows: &{row_of:?},\n    actions: &{:?},", rows.concat());
    let _ = writeln!(code, "    lists: &[{}],", lists.iter().map(|(s, r)| format!("({s}, &{r:?})")).collect::<Vec<_>>().join(", "));
    let _ = writeln!(code, "    relevant: &[{}],", list(&relevant));
    let _ = writeln!(code, "    productions: &{:?},", productions.iter().map(|p| (p.0, p.1.len())).collect::<Vec<_>>());
    let _ = writeln!(code, "    rules: {count}, names: &{:?},", rules.iter().map(|r| r.0).collect::<Vec<_>>());
    let _ = writeln!(code, "    goto_rows: &{goto_of:?},\n    gotos: &{:?},", goto_rows.concat());
    let _ = writeln!(code, "    want_rows: &{want_of:?}, wants: &[{}], firsts: &{firsts:?},\n}};", list(&wants));
    Ok(code)
}
