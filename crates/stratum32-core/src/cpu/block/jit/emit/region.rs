//! Lower a bounded graph of decoded blocks to structured Wasm. Forward edges
//! branch directly out of nested blocks. Back edges re-enter through a bounded
//! br_table, so a region can contain several loops and shared callees.
//! No guest-provided address is ever used as a Wasm branch index.
use super::*;
use crate::cpu::block::UNLINKED;

const MAX_BLOCKS: usize = 64;
const MAX_OPS: usize = 512;

struct Node<'a> {
    block: &'a Block,
    ops: &'a [Op],
}

impl Node<'_> {
    fn start(&self) -> u32 {
        self.block.ips[0]
    }

    fn end(&self) -> u32 {
        self.block.ips[self.ops.len()]
    }

    fn continuation(&self) -> Option<u32> {
        matches!(self.ops.last()?.k, Kind::CallRel | Kind::CallInd).then(|| self.end())
    }

    // Include both sides of a branch and both callee and return site.
    // Predicted indirect targets are rechecked on every transfer.
    fn targets(&self) -> [Option<u32>; 4] {
        use Kind::*;
        let last = self.ops.last().unwrap();
        let end = Some(self.end());
        match last.k {
            JmpRel => [Some(last.disp), None, None, None],
            JccRel | CountBranch | CallRel => [Some(last.disp), end, None, None],
            CallInd | JmpInd => {
                let [a, b, c] = self
                    .block
                    .indirect_targets
                    .map(|ip| (ip != UNLINKED).then_some(ip));
                [a, self.continuation(), b, c]
            }
            Ret => [None; 4],
            _ => [end, None, None, None],
        }
    }
}

fn collect(decoder: &BlockInterpreter, root: usize) -> Vec<Node<'_>> {
    let entry = &decoder.blocks[root];
    let mut nodes = vec![Node {
        block: entry,
        ops: prefix(entry),
    }];
    let mut total = nodes[0].ops.len();
    let mut current = 0;
    while current < nodes.len() {
        for target in nodes[current].targets().into_iter().flatten() {
            if nodes.len() == MAX_BLOCKS || nodes.iter().any(|n| n.start() == target) {
                continue;
            }
            // No speculative fetch or cache eviction during compilation.
            // The decoder is scoped to one generation and thunk limit.
            let Some(id) = decoder.lookup(target) else {
                continue;
            };
            let block = &decoder.blocks[id];
            let ops = prefix(block);
            if ops.is_empty() || total + ops.len() > MAX_OPS {
                continue;
            }
            total += ops.len();
            nodes.push(Node { block, ops });
        }
        current += 1;
    }
    nodes
}

// Same adjacent condition/inverse pairs as BlockInterpreter::cond_code.
pub(super) fn condition(i: &mut InstructionSink, cc: u8) {
    match cc / 2 {
        0..=5 => {
            let mask = [OF, CF, ZF, CF | ZF, SF, PF][(cc / 2) as usize];
            i.local_get(FLAGS).i32_const(mask as i32).i32_and();
        }
        _ => {
            i.local_get(FLAGS)
                .i32_const(7)
                .i32_shr_u()
                .local_get(FLAGS)
                .i32_const(11)
                .i32_shr_u()
                .i32_xor()
                .i32_const(1)
                .i32_and();
            if cc >= 14 {
                i.local_get(FLAGS).i32_const(ZF as i32).i32_and().i32_or();
            }
        }
    }
    if cc & 1 != 0 {
        i.i32_eqz();
    }
}

fn edge(
    i: &mut InstructionSink,
    nodes: &[Node],
    from: usize,
    target: u32,
    nested: u32,
    dispatch: bool,
) {
    let exit = (nodes.len() - from) as u32 + nested;
    i.i32_const(target as i32).local_set(IP);
    let Some(to) = nodes.iter().position(|n| n.start() == target) else {
        i.br(exit);
        return;
    };
    // Require an entire successor to fit, using subtraction to avoid
    // overflow when the caller supplies a budget near u32::MAX.
    i.local_get(BUDGET)
        .local_get(RAN)
        .i32_sub()
        .i32_const(nodes[to].ops.len() as i32)
        .i32_lt_u()
        .br_if(exit);
    if from != to {
        i.local_get(LINKS).i32_const(1).i32_add().local_set(LINKS);
    }
    if to <= from {
        if dispatch {
            i.i32_const(to as i32).local_set(DISPATCH);
        }
        i.br(exit - 1);
    } else if nested != 0 || to != from + 1 {
        i.br((to - from - 1) as u32 + nested);
    }
}

// In a large program a loop's cold exit can reach dozens of unrelated
// blocks. Only keep nodes with a path back to the entry. Keep call graphs
// intact because RET continuations depend on the guest stack.
fn trim_exits(nodes: &mut Vec<Node<'_>>) {
    if nodes.iter().any(|n| n.continuation().is_some()) {
        return;
    }
    let mut keep = 1u64;
    loop {
        let previous = keep;
        for (i, node) in nodes.iter().enumerate().rev() {
            if keep & (1 << i) == 0
                && node.targets().into_iter().flatten().any(|ip| {
                    nodes
                        .iter()
                        .enumerate()
                        .any(|(j, n)| keep & (1 << j) != 0 && n.start() == ip)
                })
            {
                keep |= 1 << i;
            }
        }
        if previous == keep {
            break;
        }
    }
    nodes.retain(|_| {
        let retain = keep & 1 != 0;
        keep >>= 1;
        retain
    });
}

pub(super) fn emit(
    f: &mut Function,
    decoder: &BlockInterpreter,
    root: usize,
    pressure: bool,
) -> Option<bool> {
    let mut nodes = collect(decoder, root);
    if pressure {
        trim_exits(&mut nodes);
    }
    // For acyclic routines only count the linear prefix. Mutually exclusive
    // paths or predicted callees do not amortize the host transition.
    let entry = nodes[0].start();
    let cycle = nodes.iter().any(|n| n.targets().contains(&Some(entry)));
    if !cycle {
        let mut straight = 0;
        for node in &nodes {
            straight += node.ops.len();
            if !matches!(
                node.block.ops.get(node.ops.len()).map(|op| op.k),
                Some(Kind::BlockEnd)
            ) {
                break;
            }
        }
        if straight < 96
            || !nodes
                .iter()
                .any(|n| matches!(n.ops.last().unwrap().k, Kind::Ret))
        {
            return None;
        }
    }
    let has_x87 = nodes.iter().any(|n| n.ops.iter().any(x87::supports));
    if has_x87 {
        x87::begin(&mut f.instructions());
    }
    f.instructions().block(Empty).loop_(Empty);
    // A reducible loop with no internal back edges needs no dispatch
    // table. All back edges go directly to the outer Wasm loop. Returns
    // can also reach a non-root continuation, so keep dispatch for them.
    let dispatch = nodes.len() > 1
        && nodes.iter().enumerate().any(|(k, n)| {
            matches!(n.ops.last().unwrap().k, Kind::Ret)
                || n.targets().into_iter().flatten().any(|target| {
                    nodes
                        .iter()
                        .take(k + 1)
                        .skip(1)
                        .any(|prev| prev.start() == target)
                })
        });
    for _ in nodes.iter().skip(1) {
        f.instructions().block(Empty);
    }
    if dispatch {
        f.instructions().block(Empty);

        let count = nodes.len() as u32;
        f.instructions()
            .local_get(DISPATCH)
            .br_table(0..count, count + 1)
            .end();
    }
    for (k, node) in nodes.iter().enumerate() {
        if k != 0 {
            f.instructions().end();
        }
        let dead = dead_flags(node.ops);
        for (index, op) in node.ops.iter().enumerate() {
            instruction(
                f,
                op,
                node.ops[..index].last(),
                dead & (1u64 << index) != 0,
                node.block.ips[index],
                node.block.ips[index + 1],
                index as u32,
                (nodes.len() - k) as u32,
            );
        }
        let mut i = f.instructions();
        i.local_get(RAN)
            .i32_const(node.ops.len() as i32)
            .i32_add()
            .local_set(RAN);
        let last = node.ops.last().unwrap();
        let exit = (nodes.len() - k) as u32;
        match last.k {
            Kind::Ret => {
                // Stack data is authoritative, including a guest-modified
                // return address. Only jump to known, decoded continuations.
                for target in nodes.iter().filter_map(Node::continuation) {
                    if nodes.iter().any(|n| n.start() == target) {
                        i.local_get(IP).i32_const(target as i32).i32_eq().if_(Empty);
                        edge(&mut i, &nodes, k, target, 1, dispatch);
                        i.end();
                    }
                }
                i.br(exit);
                continue;
            }
            Kind::CallInd | Kind::JmpInd => {
                for target in node.block.indirect_targets {
                    if nodes.iter().any(|n| n.start() == target) {
                        i.local_get(IP).i32_const(target as i32).i32_eq().if_(Empty);
                        edge(&mut i, &nodes, k, target, 1, dispatch);
                        i.end();
                    }
                }
                i.br(exit);
                continue;
            }
            _ => {}
        }
        let primary = node.targets()[0].unwrap();
        if matches!(last.k, Kind::JccRel | Kind::CountBranch) {
            let fall = node.end();
            if matches!(last.k, Kind::CountBranch) {
                let ecx = GPR + crate::cpu::ECX as u32;
                i.local_get(ecx);
                if last.r == 3 {
                    i.i32_eqz();
                } else {
                    // LOOPcc decrements ECX without affecting arithmetic flags.
                    i.i32_const(1).i32_sub().local_tee(ecx);
                    if last.r != 0 {
                        i.i32_eqz().i32_eqz();
                        i.local_get(FLAGS).i32_const(ZF as i32).i32_and().i32_eqz();
                        if last.r == 1 {
                            i.i32_eqz();
                        }
                        i.i32_and();
                    }
                }
            } else {
                condition(&mut i, last.r);
            }
            i.if_(Empty);
            edge(&mut i, &nodes, k, primary, 1, dispatch);
            i.end();
            edge(&mut i, &nodes, k, fall, 0, dispatch);
        } else {
            edge(&mut i, &nodes, k, primary, 0, dispatch);
        }
    }
    f.instructions().end().end();
    if has_x87 {
        x87::finish(&mut f.instructions());
    }
    Some(has_x87)
}
