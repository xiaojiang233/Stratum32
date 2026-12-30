//! Lower a bounded graph of decoded blocks to structured Wasm. Forward edges
//! branch directly out of nested blocks. Back edges to the entry branch to the
//! loop header. Other edges exit with a precise EIP for the next dispatch.
use super::*;

const MAX_BLOCKS: usize = 8;
const MAX_OPS: usize = 128;

struct Node<'a> {
    block: &'a Block,
    ops: &'a [Op],
}

impl Node<'_> {
    fn start(&self) -> u32 {
        self.block.ips[0]
    }

    // Return the primary destination and, for Jcc, the fall-through.
    fn targets(&self) -> (u32, Option<u32>) {
        let last = self.ops.last().unwrap();
        let end = self.block.ips[self.ops.len()];
        match last.k {
            Kind::JmpRel => (last.disp, None),
            Kind::JccRel | Kind::CountBranch => (last.disp, Some(end)),
            _ => (end, None),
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
        let (primary, fall) = nodes[current].targets();
        for target in [Some(primary), fall].into_iter().flatten() {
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
fn condition(i: &mut InstructionSink, cc: u8) {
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

fn edge(i: &mut InstructionSink, nodes: &[Node], from: usize, target: u32, nested: u32) {
    let exit = (nodes.len() - from) as u32 + nested;
    i.i32_const(target as i32).local_set(IP);
    let Some(to) = nodes
        .iter()
        .position(|n| n.start() == target)
        .filter(|&to| to == 0 || to > from)
    else {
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
    i.br(if to == 0 {
        exit - 1
    } else {
        (to - from - 1) as u32 + nested
    });
}

pub(super) fn emit(f: &mut Function, decoder: &BlockInterpreter, root: usize) -> Option<bool> {
    let nodes = collect(decoder, root);
    // A straight-line region exits on every dispatch. Entering JS, staging
    // memory and compiling a module costs more than those few micro-ops.
    let entry = nodes[0].start();
    if !nodes.iter().any(|n| {
        let (target, fall) = n.targets();
        target == entry || fall == Some(entry)
    }) {
        return None;
    }
    let has_x87 = nodes.iter().any(|n| n.ops.iter().any(x87::supports));
    if has_x87 {
        x87::begin(&mut f.instructions());
    }
    f.instructions().block(Empty).loop_(Empty);
    for _ in 1..nodes.len() {
        f.instructions().block(Empty);
    }
    for (k, node) in nodes.iter().enumerate() {
        if k != 0 {
            f.instructions().end();
        }
        for (index, op) in node.ops.iter().enumerate() {
            instruction(
                f,
                op,
                node.ops[..index].last(),
                node.block.ips[index],
                index as u32,
                (nodes.len() - k) as u32,
            );
        }
        let mut i = f.instructions();
        i.local_get(RAN)
            .i32_const(node.ops.len() as i32)
            .i32_add()
            .local_set(RAN);
        let (primary, fall) = node.targets();
        if let Some(fall) = fall {
            let last = node.ops.last().unwrap();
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
            edge(&mut i, &nodes, k, primary, 1);
            i.end();
            edge(&mut i, &nodes, k, fall, 0);
        } else {
            edge(&mut i, &nodes, k, primary, 0);
        }
    }
    f.instructions().end().end();
    if has_x87 {
        x87::finish(&mut f.instructions());
    }
    Some(has_x87)
}
