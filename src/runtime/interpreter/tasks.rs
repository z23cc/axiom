//! Calls and tasks: what the interpreter needs a stack for.
//!
//! A deep recursion goes on in a new thread when the stack of its thread is nearly full, and ends
//! with a fault at `MAX_CALL_DEPTH`.
//!
//! The tasks of a program take turns, so that a run stays deterministic. Each one has a thread, but
//! only the one with the state of the program runs. It passes the state on when it has to wait for
//! a message.

use super::*;
use crate::opt::concurrent::{can_leave, Branch};
use std::sync::mpsc::{channel, Sender};
use std::thread::{Builder, JoinHandle};

/// A native program can go deeper than this, but it also crashes there.
const MAX_CALL_DEPTH: usize = 10_000;

const MB: usize = 1 << 20;
/// The stack that is left when a call gets a new one. The code of one function needs less.
const SPARE_STACK: usize = MB;
const NEW_STACK: usize = 64 * MB;
/// A thread of the caller can have only 2 MB.
const STACK_OF_CALLER: usize = MB;

/// The part of a thread's stack that calls can use.
#[derive(Clone, Copy, Default)]
pub(super) struct Stack {
    base: usize,
    size: usize,
}

impl Stack {
    /// From here on, `size` bytes.
    fn here(size: usize) -> Self {
        Stack {
            base: stack_address(),
            size,
        }
    }

    fn is_full(&self) -> bool {
        self.base.abs_diff(stack_address()) > self.size
    }
}

#[inline(never)]
fn stack_address() -> usize {
    let here = 0u8;
    std::hint::black_box(&here) as *const u8 as usize
}

/// The arena and the memory scope that the runtime keeps for a thread.
#[derive(Clone, Copy)]
pub(crate) struct ThreadWork([usize; 2]);

impl ThreadWork {
    pub(crate) fn of_this_thread() -> Self {
        let mut work = [std::ptr::null_mut(); 2];
        unsafe { crate::backend::jit_rt::axiom_thread_work_get(work.as_mut_ptr()) };
        ThreadWork(work.map(|p| p as usize))
    }

    /// For a task: its memory counts for the program, but it is not in the arena of its parent.
    pub(crate) fn without_arena(self) -> Self {
        ThreadWork([0, self.0[1]])
    }

    pub(crate) fn give_to_this_thread(self) {
        let work = self.0.map(|p| p as *mut c_void);
        unsafe { crate::backend::jit_rt::axiom_thread_work_set(work.as_ptr()) };
    }

    /// Ends the servers of the program and waits for their handlers.
    fn stop_servers(self) {
        unsafe { crate::backend::jit_rt::ax_scope_stop_servers(self.0[1] as *mut c_void) };
    }
}

pub(super) fn in_arena() -> bool {
    ThreadWork::of_this_thread().0[0] != 0
}

/// The module of the program. A task needs one that lives as long as its thread.
pub(super) enum Program<'a> {
    Borrowed(&'a Module),
    Shared(Arc<Module>),
}

impl Program<'_> {
    pub(super) fn module(&self) -> &Module {
        match self {
            Program::Borrowed(m) => m,
            Program::Shared(m) => m,
        }
    }

    fn share(&mut self) -> Program<'static> {
        let shared = match self {
            Program::Borrowed(m) => Arc::new(m.clone()),
            Program::Shared(m) => m.clone(),
        };
        *self = Program::Shared(shared.clone());
        Program::Shared(shared)
    }
}

/// What a paused task waits for.
#[derive(Clone, Copy, PartialEq)]
enum Until {
    /// Nothing. It started another task, which runs first.
    Turn,
    /// A message in this channel.
    Message(usize),
    /// The end of the tasks that it has started, itself or through other tasks.
    TasksEnd,
    /// The end of this branch of a `parallel` block.
    BranchEnd(usize),
    /// Every other task has to wait.
    Idle,
}

struct Paused {
    task: usize,
    until: Until,
    wake: Sender<Turn>,
}

/// The state of the program, on its way to the task that runs next.
struct Turn {
    world: VirtualWorld,
    memo_cache: MemoCache,
    resources: crate::stdlib::Resources,
    tasks: Tasks,
    fault: Option<RuntimeFault>,
}

/// The program itself is task 0.
#[derive(Default)]
pub(super) struct Tasks {
    paused: Vec<Paused>,
    /// Of the tasks that nobody has joined, by task.
    threads: BTreeMap<usize, JoinHandle<()>>,
    /// The task that started each task, from task 1 on.
    parents: Vec<usize>,
    /// The number of running tasks that a task has started, itself or through other tasks.
    running: BTreeMap<usize, usize>,
    /// The variables that the branches of `parallel` blocks have changed, by task.
    results: BTreeMap<usize, Vec<(String, Value)>>,
}

impl Tasks {
    fn running_below(&self, task: usize) -> usize {
        self.running.get(&task).copied().unwrap_or(0)
    }

    /// Notes for all tasks above `task` that it starts or ends.
    fn count(&mut self, mut task: usize, starts: bool) {
        while task != 0 {
            task = self.parents[task - 1];
            let running = self.running.entry(task).or_insert(0);
            match starts {
                true => *running += 1,
                false => *running -= 1,
            }
        }
    }

    /// The paused task that runs next, unless all of them wait for each other.
    fn next(&self, chans: &[VecDeque<Value>]) -> Option<usize> {
        let can_run = |p: &Paused| match p.until {
            Until::Message(chan) => !chans[chan].is_empty(),
            Until::TasksEnd => self.running_below(p.task) == 0,
            Until::BranchEnd(branch) => self.results.contains_key(&branch),
            Until::Turn | Until::Idle => false,
        };
        let paused = || self.paused.iter();
        // The one that started the last task goes first.
        paused()
            .rposition(|p| p.until == Until::Turn)
            .or_else(|| paused().position(can_run))
            .or_else(|| paused().position(|p| p.until == Until::Idle))
    }
}

impl<'a> Interpreter<'a> {
    /// Runs `body`, which is one call deeper.
    pub(super) fn deeper<R: Send>(
        &mut self,
        body: impl FnOnce(&mut Self) -> Result<R, RuntimeFault> + Send,
    ) -> Result<R, RuntimeFault> {
        if self.depth == MAX_CALL_DEPTH {
            return Err(RuntimeFault::RuntimeError(format!(
                "more than {MAX_CALL_DEPTH} calls deep"
            )));
        }
        let from_outside = self.depth == 0;
        if from_outside {
            self.stack = Stack::here(STACK_OF_CALLER);
            self.world.steps = 0;
        }
        self.depth += 1;
        let result = if self.stack.is_full() {
            self.on_new_stack(body)
        } else {
            body(self)
        };
        self.depth -= 1;
        if from_outside {
            self.end_tasks(result)
        } else {
            result
        }
    }

    #[inline(never)]
    fn on_new_stack<R: Send>(
        &mut self,
        body: impl FnOnce(&mut Self) -> Result<R, RuntimeFault> + Send,
    ) -> Result<R, RuntimeFault> {
        let stack = self.stack;
        let work = ThreadWork::of_this_thread();
        let result = std::thread::scope(|scope| {
            let this = &mut *self;
            let thread = Builder::new()
                .stack_size(NEW_STACK)
                .spawn_scoped(scope, move || {
                    work.give_to_this_thread();
                    this.stack = Stack::here(NEW_STACK - SPARE_STACK);
                    let result = body(this);
                    (result, ThreadWork::of_this_thread())
                })
                .map_err(no_thread)?;
            match thread.join() {
                Ok((result, work)) => {
                    work.give_to_this_thread();
                    result
                }
                Err(panic) => std::panic::resume_unwind(panic),
            }
        });
        self.stack = stack;
        result
    }

    pub(super) fn spawn(
        &mut self,
        body: &Block,
        env: &BTreeMap<String, Value>,
    ) -> Result<(), RuntimeFault> {
        if self.probe.is_some() {
            return Err(live::unsupported("spawn"));
        }
        self.start(body.clone(), env.clone(), 1, None)?;
        Ok(())
    }

    /// Runs a `parallel` block. Its branches are tasks that end before it ends.
    pub(super) fn exec_parallel(
        &mut self,
        body: &Block,
        env: &mut BTreeMap<String, Value>,
    ) -> Result<ControlFlow, RuntimeFault> {
        let is_channel = |name: &str| matches!(env.get(name), Some(Value::ChanHandle(_)));
        let branches = Branch::all(body, &is_channel);
        let in_order = branches.len() < 2 || can_leave(&mut body.clone(), false);
        if in_order || self.probe.is_some() {
            return self.exec_block(body, env);
        }
        let mut tasks = Vec::with_capacity(branches.len());
        for branch in branches {
            let block = branch.block(body.span);
            let halves = branch.sets.iter().map(|name| stmt::high_half(name));
            let sets = halves.chain(branch.sets.iter().cloned()).collect();
            tasks.push(self.start(block, env.clone(), self.depth, Some(sets))?);
        }
        for task in tasks {
            if !self.tasks.results.contains_key(&task) {
                self.pause(Until::BranchEnd(task), None)?;
            }
            env.extend(self.tasks.results.remove(&task).unwrap_or_default());
            if let Some(thread) = self.tasks.threads.remove(&task) {
                join(thread);
            }
        }
        Ok(ControlFlow::Normal(Value::Unit))
    }

    /// Runs `body` as a task, until it ends or has to wait. The values that it leaves in the
    /// variables `sets` go to `results`.
    fn start(
        &mut self,
        body: Block,
        mut env: BTreeMap<String, Value>,
        depth: usize,
        sets: Option<BTreeSet<String>>,
    ) -> Result<usize, RuntimeFault> {
        let nth = self.tasks.parents.len() + 1;
        if let Some(events) = &mut self.world.sandbox {
            if nth > 128 {
                return Err(RuntimeFault::RuntimeError(
                    "sandbox task quota exceeded".into(),
                ));
            }
            if events.len() < 128 {
                events.push(format!(
                    "{}:task {} starts {nth}",
                    self.world.steps, self.task
                ));
            }
        }
        let mut task = Interpreter {
            module: self.module.share(),
            coverage: self.coverage.clone(),
            coverage_module: self.coverage_module,
            tables_def: self.tables_def.clone(),
            fns: self.fns.clone(),
            types: self.types.clone(),
            tests: self.tests.clone(),
            with_old: self.with_old.clone(),
            on_entry: self.on_entry.clone(),
            handlers: self.handlers.clone(),
            memo_cache: BTreeMap::new(),
            resources: crate::stdlib::Resources::default(),
            world: VirtualWorld::new(0),
            tasks: Tasks::default(),
            task: nth,
            depth,
            rejected: false,
            of_handler: self.of_handler,
            stack: Stack::default(),
            probe: None,
            refused: self.refused.clone(),
            in_measure: false,
            fuel: Fuel::User,
            steps_of_checks: 0,
        };
        let work = ThreadWork::of_this_thread().without_arena();
        let (wake, turn) = channel();
        let thread = Builder::new().spawn(move || {
            work.give_to_this_thread();
            let Ok(turn) = turn.recv() else { return };
            task.stack = Stack::here(STACK_OF_CALLER);
            // A `return` ends the task, not the function that started it.
            let result = task.take_turn(turn);
            let result = result.and_then(|()| task.exec_block(&body, &mut env));
            if !matches!(result, Err(RuntimeFault::ProgramEnded)) {
                task.tasks.count(nth, false);
                if let Some(sets) = sets {
                    let changed = sets.iter().filter_map(|name| env.remove_entry(name));
                    task.tasks.results.insert(nth, changed.collect());
                }
                task.pass_turn(result.err());
            }
        });
        self.tasks.threads.insert(nth, thread.map_err(no_thread)?);
        self.tasks.parents.push(self.task);
        self.tasks.count(nth, true);
        self.pause(Until::Turn, Some(wake))?;
        Ok(nth)
    }

    /// Waits until the channel `chan` has a message.
    pub(super) fn wait_for_message(&mut self, chan: usize) -> Result<(), RuntimeFault> {
        match self.world.chans.get(chan) {
            Some(messages) if messages.is_empty() => self.pause(Until::Message(chan), None),
            _ => Ok(()),
        }
    }

    /// Lets other tasks run: first the one that waits at `next`.
    #[inline(never)]
    fn pause(&mut self, until: Until, next: Option<Sender<Turn>>) -> Result<(), RuntimeFault> {
        let (wake, turn) = channel();
        let task = self.task;
        self.tasks.paused.push(Paused { task, until, wake });
        match next {
            Some(next) => self.give_turn(&next, None),
            None => self.pass_turn(None),
        }
        match turn.recv() {
            Ok(turn) => self.take_turn(turn),
            Err(_) if self.task == 0 => panic!("a task of the interpreter panicked"),
            Err(_) => Err(RuntimeFault::ProgramEnded),
        }
    }

    /// Waits for the tasks that this one has started, itself or through other tasks.
    pub(super) fn join_all(&mut self) -> Result<(), RuntimeFault> {
        match self.tasks.running_below(self.task) {
            0 => Ok(()),
            _ => self.pause(Until::TasksEnd, None),
        }
    }

    /// Gives the state to the task that runs next. A fault ends the program.
    fn pass_turn(&mut self, mut fault: Option<RuntimeFault>) {
        let mut next = None;
        if fault.is_none() {
            next = self.tasks.next(&self.world.chans);
            if next.is_none() {
                fault = Some(RuntimeFault::RuntimeError(
                    "deadlock: every task waits, and no task is left to send a message".into(),
                ));
            }
        }
        let main = || self.tasks.paused.iter().position(|p| p.task == 0);
        let next = next.or_else(main).expect("the program itself waits");
        let Paused { wake, .. } = self.tasks.paused.remove(next);
        self.give_turn(&wake, fault);
    }

    fn give_turn(&mut self, wake: &Sender<Turn>, fault: Option<RuntimeFault>) {
        let turn = Turn {
            world: std::mem::replace(&mut self.world, VirtualWorld::new(0)),
            memo_cache: std::mem::take(&mut self.memo_cache),
            resources: std::mem::take(&mut self.resources),
            tasks: std::mem::take(&mut self.tasks),
            fault,
        };
        wake.send(turn).expect("a paused task waits for its turn");
    }

    fn take_turn(&mut self, turn: Turn) -> Result<(), RuntimeFault> {
        self.world = turn.world;
        self.memo_cache = turn.memo_cache;
        self.resources = turn.resources;
        self.tasks = turn.tasks;
        turn.fault.map_or(Ok(()), Err)
    }

    /// Lets the tasks go on after the end of the program. The ones that wait for a message then
    /// never get one, and end too.
    fn end_tasks<R>(&mut self, mut result: Result<R, RuntimeFault>) -> Result<R, RuntimeFault> {
        if result.is_ok() && self.tasks.running_below(0) > 0 {
            if let Err(fault) = self.pause(Until::Idle, None) {
                result = Err(fault);
            }
        }
        let Tasks {
            paused, threads, ..
        } = std::mem::take(&mut self.tasks);
        drop(paused);
        threads.into_values().for_each(join);
        if self.world.outside.is_real() && !self.of_handler {
            ThreadWork::of_this_thread().stop_servers();
        }
        result
    }
}

fn join(thread: JoinHandle<()>) {
    if let Err(panic) = thread.join() {
        std::panic::resume_unwind(panic);
    }
}

fn no_thread(error: std::io::Error) -> RuntimeFault {
    RuntimeFault::RuntimeError(format!("cannot start a thread: {error}"))
}
