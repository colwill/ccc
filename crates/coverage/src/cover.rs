// The cheapest set of candidates that between them cover every element. Two callers ask it: the fixtures a
// recorded run saw (`observed::minimal`, each priced by how long it runs) and the tests a change report ties to
// each changed function (`ccc changes`, one apiece) - so "minimal" means one thing wherever it is said.
use std::collections::BTreeSet;

// search steps the exact cover may take before the greedy one stands in
const EXACT_BUDGET: usize = 200_000;
// the most elements the exact search holds: one bit apiece
const EXACT_MAX: usize = 128;

// the candidates chosen, as positions among those handed in, ascending - and whether no cheaper cover exists
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cover {
    pub picked: Vec<usize>,
    pub exact: bool,
}

// `covers[c]` holds the elements, of `0..size`, candidate `c` covers, and `costs[c]` what choosing it costs; an
// element no candidate covers is no part of the question. Two reductions come first, neither of which changes
// what the cheapest cover costs: an element goes when every candidate covering some other element covers it too
// - covering that one covers it - and a candidate goes when another covers all it does for no more. What is left
// is usually small enough to search exactly. Past `EXACT_MAX` elements or `EXACT_BUDGET` steps a greedy cover,
// with what it picked needlessly taken back out, stands in, and `exact` is false.
pub fn cheapest(covers: &[BTreeSet<usize>], costs: &[u64], size: usize) -> Cover {
    let mut by_elem: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); size];
    for (c, cover) in covers.iter().enumerate() {
        for &u in cover.iter().filter(|&&u| u < size) {
            by_elem[u].insert(c);
        }
    }
    // the elements that decide it, the fewest candidates first - which is the order the search branches in too
    let mut order: Vec<usize> = (0..size).filter(|&u| !by_elem[u].is_empty()).collect();
    order.sort_by_key(|&u| (by_elem[u].len(), u));
    let mut kept: Vec<usize> = Vec::new();
    for u in order {
        if !kept.iter().any(|&v| by_elem[v].is_subset(&by_elem[u])) {
            kept.push(u);
        }
    }
    // each candidate's share of those, as positions in `kept`
    let mut shares: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); covers.len()];
    for (k, &u) in kept.iter().enumerate() {
        for &c in &by_elem[u] {
            shares[c].insert(k);
        }
    }
    // the widest first and the cheapest of equals first, so whatever beats a candidate outright is met before it
    let mut order: Vec<usize> = (0..covers.len()).filter(|&c| !shares[c].is_empty()).collect();
    order.sort_by(|&a, &b| shares[b].len().cmp(&shares[a].len()).then(costs[a].cmp(&costs[b])).then(a.cmp(&b)));
    let mut live: Vec<usize> = Vec::new();
    for c in order {
        if !live.iter().any(|&d| costs[d] <= costs[c] && shares[c].is_subset(&shares[d])) {
            live.push(c);
        }
    }
    let reduced: Vec<BTreeSet<usize>> = live.iter().map(|&c| shares[c].clone()).collect();
    let prices: Vec<u64> = live.iter().map(|&c| costs[c]).collect();
    let found = (kept.len() <= EXACT_MAX).then(|| search(&reduced, &prices, kept.len())).flatten();
    let exact = found.is_some();
    let chosen = found.unwrap_or_else(|| prune(greedy(&reduced, &prices, kept.len()), &reduced, &prices, kept.len()));
    let mut picked: Vec<usize> = chosen.into_iter().map(|p| live[p]).collect();
    picked.sort_unstable();
    Cover { picked, exact }
}

// the cheapest cover, branching on the first element left uncovered - `None` past the step budget
fn search(covers: &[BTreeSet<usize>], costs: &[u64], size: usize) -> Option<Vec<usize>> {
    struct Search<'a> {
        masks: &'a [u128],
        costs: &'a [u64],
        by_elem: &'a [Vec<usize>],
        full: u128,
        best: Option<(u64, Vec<usize>)>,
        steps: usize,
    }
    // false once the budget runs out
    fn go(s: &mut Search, covered: u128, cost: u64, chosen: &mut Vec<usize>) -> bool {
        s.steps += 1;
        if s.steps > EXACT_BUDGET {
            return false;
        }
        if s.best.as_ref().is_some_and(|(best, _)| cost >= *best) {
            return true;
        }
        if covered == s.full {
            s.best = Some((cost, chosen.clone()));
            return true;
        }
        let first = (!covered & s.full).trailing_zeros() as usize;
        let (by_elem, masks, costs) = (s.by_elem, s.masks, s.costs);
        for &c in &by_elem[first] {
            chosen.push(c);
            let finished = go(s, covered | masks[c], cost.saturating_add(costs[c]), chosen);
            chosen.pop();
            if !finished {
                return false;
            }
        }
        true
    }
    let masks: Vec<u128> = covers.iter().map(|c| c.iter().fold(0u128, |m, &u| m | 1 << u)).collect();
    let mut by_elem: Vec<Vec<usize>> = vec![Vec::new(); size];
    for (c, cover) in covers.iter().enumerate() {
        for &u in cover {
            by_elem[u].push(c);
        }
    }
    // cheapest first, so the first cover found is already a tight bound
    for list in &mut by_elem {
        list.sort_by_key(|&c| (costs[c], c));
    }
    let full = if size == 128 { u128::MAX } else { (1u128 << size) - 1 };
    let mut search = Search { masks: &masks, costs, by_elem: &by_elem, full, best: None, steps: 0 };
    let finished = go(&mut search, 0, 0, &mut Vec::new());
    finished.then(|| search.best.map(|(_, chosen)| chosen).unwrap_or_default())
}

// a cover built by taking whichever candidate buys the most uncovered elements per unit of cost - the wider one on a tie
fn greedy(covers: &[BTreeSet<usize>], costs: &[u64], size: usize) -> Vec<usize> {
    let mut left: BTreeSet<usize> = (0..size).collect();
    let mut picked = Vec::new();
    while !left.is_empty() {
        let best = (0..covers.len())
            .map(|c| (c, covers[c].intersection(&left).count()))
            .filter(|&(_, gain)| gain > 0)
            .max_by(|&(a, ga), &(b, gb)| {
                (ga as u128 * costs[b] as u128)
                    .cmp(&(gb as u128 * costs[a] as u128))
                    .then(ga.cmp(&gb))
                    .then(b.cmp(&a))
            });
        let Some((c, _)) = best else { break };
        left.retain(|u| !covers[c].contains(u));
        picked.push(c);
    }
    picked
}

// what a greedy cover picked early, picks made later can leave needless: those go, the dearest first
fn prune(mut picked: Vec<usize>, covers: &[BTreeSet<usize>], costs: &[u64], size: usize) -> Vec<usize> {
    let mut held = vec![0usize; size];
    for &c in &picked {
        for &u in &covers[c] {
            held[u] += 1;
        }
    }
    let mut order = picked.clone();
    order.sort_by_key(|&c| (std::cmp::Reverse(costs[c]), c));
    for c in order {
        if covers[c].iter().all(|&u| held[u] > 1) {
            for &u in &covers[c] {
                held[u] -= 1;
            }
            picked.retain(|&p| p != c);
        }
    }
    picked
}

#[cfg(test)]
mod tests {
    use super::*;

    fn covered(covers: &[BTreeSet<usize>], picked: &[usize]) -> BTreeSet<usize> {
        picked.iter().flat_map(|&c| covers[c].iter().copied()).collect()
    }

    #[test]
    fn the_greedy_cover_still_covers_everything() {
        // three elements - one candidate covers two cheaply, the rest one each
        let covers: Vec<BTreeSet<usize>> = vec![BTreeSet::from([0, 1]), BTreeSet::from([1]), BTreeSet::from([2])];
        let picked = greedy(&covers, &[2, 1, 5], 3);
        assert_eq!(covered(&covers, &picked), BTreeSet::from([0, 1, 2]));
        assert_eq!(picked, vec![0, 2]);
        assert_eq!(search(&covers, &[2, 1, 5], 3), Some(vec![0, 2]));
        assert_eq!(cheapest(&covers, &[2, 1, 5], 3), Cover { picked: vec![0, 2], exact: true });
    }

    // two hundred elements is past what the search holds, but only two of them decide anything
    #[test]
    fn a_cover_too_wide_to_search_is_reduced_until_it_fits() {
        let covers: Vec<BTreeSet<usize>> = vec![(0..100).collect(), (100..200).collect(), (50..150).collect()];
        assert_eq!(cheapest(&covers, &[1, 1, 1], 200), Cover { picked: vec![0, 1], exact: true });
    }

    // a candidate covering only what a cheaper one does is never chosen over it
    #[test]
    fn a_candidate_another_beats_outright_is_passed_over() {
        let covers: Vec<BTreeSet<usize>> = vec![BTreeSet::from([0]), BTreeSet::from([0, 1]), BTreeSet::from([1])];
        assert_eq!(cheapest(&covers, &[3, 2, 1], 2), Cover { picked: vec![1], exact: true });
    }

    #[test]
    fn what_a_greedy_cover_picked_needlessly_is_taken_back() {
        let covers: Vec<BTreeSet<usize>> = vec![BTreeSet::from([0]), BTreeSet::from([1]), BTreeSet::from([0, 1])];
        assert_eq!(prune(vec![0, 1, 2], &covers, &[1, 1, 1], 2), vec![2]);
    }

    // whatever it is handed, every element a candidate covers is covered, and an exact answer is never dearer
    // than the greedy one
    #[test]
    fn every_coverable_element_is_covered_and_exact_is_never_dearer() {
        let mut seed: u64 = 0x2545_f491_4f6c_dd1d;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let price = |costs: &[u64], picked: &[usize]| picked.iter().map(|&c| costs[c]).sum::<u64>();
        for round in 0..40 {
            let size = 20 + (next() % 200) as usize;
            let candidates = 5 + (next() % 60) as usize;
            let covers: Vec<BTreeSet<usize>> =
                (0..candidates).map(|_| (0..size).filter(|_| next() % 9 == 0).collect()).collect();
            let costs: Vec<u64> = (0..candidates).map(|_| 1 + next() % 5).collect();
            let found = cheapest(&covers, &costs, size);
            let coverable: BTreeSet<usize> = covers.iter().flatten().copied().collect();
            assert_eq!(covered(&covers, &found.picked), coverable, "round {round}");
            if found.exact {
                let greedy = greedy(&covers, &costs, size);
                assert!(price(&costs, &found.picked) <= price(&costs, &greedy), "round {round}");
            }
        }
    }
}
