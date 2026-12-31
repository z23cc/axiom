use axiom::parser::parse_module;
use axiom::runtime::{Interpreter, Value};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Command(u64, u64, u64);

impl Command {
    fn record(self, name: &str) -> Value {
        let Self(id, from, amount) = self;
        Value::Struct(
            name.into(),
            BTreeMap::from([
                ("id".into(), Value::U64(id)),
                ("from".into(), Value::U64(from)),
                ("amount".into(), Value::U64(amount)),
            ]),
        )
    }
}

#[derive(Clone)]
struct Model {
    opening: [u64; 2],
    accepted: Vec<Command>,
}

impl Model {
    // Reconstruct balances from the journal in signed, widened arithmetic.
    fn balances(&self) -> [i128; 2] {
        let net: i128 = self
            .accepted
            .iter()
            .map(|&Command(_, from, amount)| {
                if from == 0 {
                    i128::from(amount)
                } else {
                    -i128::from(amount)
                }
            })
            .sum();
        [
            i128::from(self.opening[0]) - net,
            i128::from(self.opening[1]) + net,
        ]
    }

    fn submit(&mut self, cmd: Command) -> Result<Option<Command>, u64> {
        let Command(id, from, amount) = cmd;
        let last = self.accepted.last().copied();
        if id == 0 || last.is_some_and(|c| id < c.0) {
            return Err(1);
        }
        if last.is_some_and(|c| id == c.0) {
            return if last == Some(cmd) { Ok(None) } else { Err(2) };
        }
        let balances = self.balances();
        let (src, dst) = match from {
            0 => (balances[0], balances[1]),
            1 => (balances[1], balances[0]),
            _ => return Err(3),
        };
        let amount = i128::from(amount);
        if amount == 0 {
            return Err(4);
        }
        if src - amount < 0 {
            return Err(5);
        }
        if dst + amount > i128::from(u64::MAX) {
            return Err(6);
        }
        self.accepted.push(cmd);
        Ok(Some(cmd))
    }

    fn state(&self) -> Value {
        let [left, right] = self.balances().map(|n| Value::U64(n.try_into().unwrap()));
        let Command(id, from, amount) = self.accepted.last().copied().unwrap_or(Command(0, 0, 0));
        Value::Struct(
            "State".into(),
            BTreeMap::from([
                ("left".into(), left),
                ("right".into(), right),
                ("last_id".into(), Value::U64(id)),
                ("last_from".into(), Value::U64(from)),
                ("last_amount".into(), Value::U64(amount)),
            ]),
        )
    }
}

#[derive(Clone)]
struct Run {
    actual: Value,
    model: Model,
    path: Vec<Command>,
}

impl Run {
    fn start(vm: &mut Interpreter<'_>, opening: [u64; 2]) -> Self {
        let actual = vm.call_fn("initial", &mut opening.map(Value::U64)).unwrap();
        let model = Model {
            opening,
            accepted: Vec::new(),
        };
        assert_eq!(actual, model.state(), "opening {opening:?}");
        Self {
            actual,
            model,
            path: Vec::new(),
        }
    }

    fn step(&mut self, vm: &mut Interpreter<'_>, cmd: Command) {
        self.path.push(cmd);
        let case = format!("{:?} -> {:?}", self.model.opening, self.path);
        let mut args = [self.actual.clone(), cmd.record("Command")];
        let result = vm
            .call_fn("apply", &mut args)
            .unwrap_or_else(|e| panic!("{case}: {e:?}"));
        let Value::Variant(_, tag, payload) = &result else {
            panic!("{case}: {result:?}");
        };
        match self.model.submit(cmd) {
            Err(code) => {
                assert_eq!(tag, "Err", "{case}: {result:?}");
                let error = Value::Struct(
                    "LedgerError".into(),
                    BTreeMap::from([("code".into(), Value::U64(code))]),
                );
                assert_eq!(
                    payload,
                    &BTreeMap::from([("error".into(), error)]),
                    "{case}"
                );
                assert_eq!(args[0], self.actual, "{case}");
            }
            Ok(expected) => {
                assert_eq!(tag, "Ok", "{case}: {result:?}");
                let Value::Struct(_, transition) = &payload["value"] else {
                    panic!("{case}: {result:?}");
                };
                let Value::Variant(_, kind, fields) = &transition["event"] else {
                    panic!("{case}: {result:?}");
                };
                match expected {
                    None => assert!(kind == "None" && fields.is_empty(), "{case}: {result:?}"),
                    Some(event) => {
                        assert_eq!(kind, "Some", "{case}");
                        assert_eq!(fields["value"], event.record("Event"), "{case}");
                    }
                }
                self.actual = transition["state"].clone();
            }
        }
        assert_eq!(self.actual, self.model.state(), "{case}");
    }
}

const COMMANDS: [Command; 10] = [
    Command(0, 0, 0),
    Command(1, 0, 1),
    Command(1, 1, 1),
    Command(1, 0, 2),
    Command(3, 2, 0),
    Command(3, 0, 0),
    Command(3, 0, 1),
    Command(3, 1, 2),
    Command(4, 0, 2),
    Command(4, 1, 1),
];

fn explore(vm: &mut Interpreter<'_>, run: &Run, remaining: usize) -> usize {
    if remaining == 0 {
        return 0;
    }
    let mut count = 0;
    for cmd in COMMANDS {
        let mut child = run.clone();
        child.step(vm, cmd);
        count += 1 + explore(vm, &child, remaining - 1);
    }
    count
}

#[test]
fn every_prefix_through_four_commands_matches_the_journal() {
    let module = parse_module(include_str!("../examples/ledger/ledger.ax")).unwrap();
    for opening in [[2, 0], [1, 2], [u64::MAX, 1]] {
        let mut vm = Interpreter::new(&module, 1);
        let root = Run::start(&mut vm, opening);
        assert_eq!(explore(&mut vm, &root, 4), 11_110);
    }
}

#[test]
fn maximum_amount_and_id_do_not_wrap_or_reopen_old_requests() {
    let module = parse_module(include_str!("../examples/ledger/ledger.ax")).unwrap();
    let mut vm = Interpreter::new(&module, 1);
    let max = u64::MAX;
    let mut run = Run::start(&mut vm, [max, 0]);
    let first = Command(1, 0, max);
    let last = Command(max, 1, max);
    for cmd in [
        first,
        Command(max, 0, 1),
        first,
        last,
        first,
        Command(0, 0, 1),
        Command(max, 1, 1),
        last,
    ] {
        run.step(&mut vm, cmd);
    }
}
