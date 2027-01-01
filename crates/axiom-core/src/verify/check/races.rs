//! Code that runs at the same time as other code: the turns of a `par_for` and the branches of a
//! `parallel`. The check of each expression and statement notes here what it uses, so no use is
//! left out because of the form that it has.
use super::performed::By;
use super::*;
use crate::opt::concurrent::Branch;
use crate::verify::expr_ty::vec_elem_ty;

/// Something that two threads can use at the same time.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Shared {
    /// By its binding id.
    Variable(usize),
    /// A column of a table, or all of its columns.
    Table(String, Option<String>),
}

impl Shared {
    fn overlaps(&self, other: &Self) -> bool {
        match (self, other) {
            (Shared::Table(a, Some(x)), Shared::Table(b, Some(y))) => (a, x) == (b, y),
            _ => self.is_with(other),
        }
    }

    /// Whether both are the same variable, or in the same table.
    fn is_with(&self, other: &Self) -> bool {
        match (self, other) {
            (Shared::Table(a, _), Shared::Table(b, _)) => a == b,
            _ => self == other,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    /// The element or the row that this variable names.
    At(usize),
    /// Only how many elements there are.
    Length,
    Any,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum How {
    Reads,
    Moves,
    /// Moves or changes another variable that can have the same storage.
    ByOtherName,
    Changes,
    /// `x = ..`, `x.push(..)` or `f(mut x)`: two branches of a `parallel` cannot do this with the
    /// same variable, although branches that name it run one after another.
    Assigns,
}

/// One use of a variable or a table.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Use {
    shared: Shared,
    part: Part,
    how: How,
    /// How the program calls what it uses.
    pub(super) name: String,
    /// Whether this reaches storage that other names can have, too. Of all else that a closure
    /// captures, it uses only a copy of its own.
    is_common: bool,
}

impl Use {
    pub(super) fn changes(&self) -> bool {
        self.how >= How::ByOtherName
    }

    /// The code of the error for a race.
    pub(super) fn race_code(&self) -> &'static str {
        match self.shared {
            Shared::Variable(_) => "DATA_RACE_SHARED_MUT",
            Shared::Table(..) => "DATA_RACE_TABLE_ALIAS",
        }
    }

    /// Whether the code names `self.shared`, also in a closure or a function that it runs.
    fn is_direct(&self) -> bool {
        self.how != How::ByOtherName
    }

    /// Whether two threads cannot do both at the same time.
    pub(super) fn is_race(&self, other: &Self) -> bool {
        let (a, b) = (self, other);
        let is_reached = |a: &Self, b: &Self| a.is_direct() || b.is_common;
        a.shared.is_with(&b.shared)
            && a.how.max(b.how) != How::Reads
            && (a.is_direct() || b.is_direct())
            && is_reached(a, b)
            && is_reached(b, a)
    }
}

pub(super) type Uses = Vec<(Use, Span)>;

impl Checker<'_> {
    /// Runs `check` on code that runs at the same time as other code, and tells what that uses.
    fn at_the_same_time(&mut self, check: impl FnOnce(&mut Self)) -> Uses {
        self.parallel += 1;
        let ((), used) = self.with_uses(check);
        self.parallel -= 1;
        used
    }

    /// Runs `check` on some code, and tells what that uses.
    pub(super) fn with_uses<T>(&mut self, check: impl FnOnce(&mut Self) -> T) -> (T, Uses) {
        let before = self.used.len();
        self.noting += 1;
        let checked = check(self);
        self.noting -= 1;
        let used = self.used[before..].to_vec();
        if !self.notes_uses() {
            self.used.truncate(before);
        }
        (checked, used)
    }

    fn notes_uses(&self) -> bool {
        self.noting > 0 || self.closure.is_some()
    }

    fn note(&mut self, used: Use, span: Span) {
        if !self.notes_uses() {
            return;
        }
        let reaches_others = used.is_common && used.is_direct() && used.how != How::Reads;
        if let (Shared::Variable(var), true) = (&used.shared, reaches_others) {
            for other in self.other_names(*var) {
                let other = Use {
                    shared: Shared::Variable(other),
                    part: Part::Any,
                    how: How::ByOtherName,
                    ..used.clone()
                };
                self.used.push((other, span));
            }
        }
        self.used.push((used, span));
    }

    /// The variables that can have the storage of `var`, or a part of it.
    fn other_names(&self, var: usize) -> BTreeSet<usize> {
        let mut found = BTreeSet::from([var]);
        let mut left = vec![var];
        while let Some(var) = left.pop() {
            for other in self.moves.shared.others(var) {
                // Two containers do not share storage because one closure uses both.
                if !self.closure_code.contains_key(&other) && found.insert(other) {
                    left.push(other);
                }
            }
        }
        found.remove(&var);
        found
    }

    /// Notes what a closure or a function does that runs here.
    pub(super) fn note_uses(&mut self, uses: &BTreeSet<Use>, span: Span) {
        for used in uses {
            self.note(used.clone(), span);
        }
    }

    /// What code that is a closure did after the first `before` uses. The variables from `first` on
    /// are its own.
    pub(super) fn uses_of_closure(&mut self, before: usize, first: usize) -> BTreeSet<Use> {
        let used = self
            .used
            .split_off(before)
            .into_iter()
            .map(|(used, _)| used);
        let is_outside = |used: &Use| match used.shared {
            Shared::Variable(var) => var < first && used.is_common,
            Shared::Table(..) => true,
        };
        used.filter(is_outside).collect()
    }

    /// The containers in `uses`.
    pub(super) fn containers(uses: &BTreeSet<Use>) -> Vec<lending::Root> {
        let root = |used: &Use| match used.shared {
            Shared::Variable(var) => Some(lending::Root {
                var,
                name: used.name.clone(),
            }),
            Shared::Table(..) => None,
        };
        uses.iter().filter_map(root).collect()
    }

    fn use_of_variable(&self, (name, info): (&str, &VarInfo), part: Part, how: How) -> Use {
        Use {
            shared: Shared::Variable(info.binding_id),
            part,
            how,
            name: name.to_string(),
            is_common: self.is_owned_heap_handle_ty(&info.ty),
        }
    }

    /// Notes a use of all that the variable `name` holds.
    pub(super) fn note_whole(&mut self, var: (&str, &VarInfo), how: How, span: Span) {
        self.note(self.use_of_variable(var, Part::Any, how), span);
    }

    /// Notes that the variable `name` gets a new value. The other names keep the old one.
    pub(super) fn note_new_value(&mut self, var: (&str, &VarInfo), span: Span) {
        let used = Use {
            is_common: false,
            ..self.use_of_variable(var, Part::Any, How::Assigns)
        };
        self.note(used, span);
    }

    /// Notes that the call of `method` uses the variable `name`.
    pub(super) fn note_method(
        &mut self,
        (name, info): (&str, &VarInfo),
        method: &str,
        args: &[CallArg],
        env: &BTreeMap<String, VarInfo>,
        span: Span,
    ) {
        let owner = match self.resolve_alias(&info.ty) {
            TypeExpr::Named(owner) => owner.as_str(),
            _ => "",
        };
        let Some(op) = builtins::lookup(owner, method, false) else {
            return self.note_whole((name, info), How::Reads, span);
        };
        let part = match (method, args) {
            ("get" | "set", [index, ..]) if Self::has_index(owner) => {
                Self::part_at(&index.expr, env)
            }
            ("len" | "rows" | "cols", _) => Part::Length,
            _ => Part::Any,
        };
        let how = match method {
            "push" | "pop" | "set" | "remove" => How::Assigns,
            _ if op.mutates => How::Changes,
            _ => How::Reads,
        };
        self.note(self.use_of_variable((name, info), part, how), span);
    }

    /// Whether the elements of the container `owner` are apart. An insert changes all of a map.
    fn has_index(owner: &str) -> bool {
        vec_elem_ty(owner).is_some() || owner == "Tensor"
    }

    /// Notes `name[index] = ..`.
    pub(super) fn note_index_change(
        &mut self,
        (name, info): (&str, &VarInfo),
        index: &Expr,
        env: &BTreeMap<String, VarInfo>,
        span: Span,
    ) {
        let part = match self.resolve_alias(&info.ty) {
            TypeExpr::Named(owner) if Self::has_index(owner) => Self::part_at(index, env),
            _ => Part::Any,
        };
        let used = self.use_of_variable((name, info), part, How::Assigns);
        self.note(used, span);
    }

    fn part_at(index: &Expr, env: &BTreeMap<String, VarInfo>) -> Part {
        match Self::peel_transparent_expr(index) {
            Expr::Var(name, _) => (env.get(name)).map_or(Part::Any, |i| Part::At(i.binding_id)),
            _ => Part::Any,
        }
    }

    /// The use of the variable or the column that `e` names an element of, or a part of that.
    fn use_of(&self, e: &Expr, how: How, env: &BTreeMap<String, VarInfo>) -> Option<Use> {
        let of_variable = |name: &String, part: Part| {
            let info = env.get(name)?;
            Some(self.use_of_variable((name, info), part, how))
        };
        match Self::peel_transparent_expr(e) {
            Expr::TableIndex { table, key, .. } => {
                let part = Self::part_at(key, env);
                match self.tables.contains_key(table) {
                    true => Some(Self::use_of_table(table, None, part, how)),
                    false => of_variable(table, part),
                }
            }
            Expr::FieldAccess { expr, field, .. } => {
                let mut used = self.use_of(expr, how, env)?;
                used.narrow(field);
                Some(used)
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } if method == "get" => of_variable(receiver, Self::part_at(&args.first()?.expr, env)),
            _ => None,
        }
    }

    fn use_of_table(table: &str, column: Option<&str>, part: Part, how: How) -> Use {
        let mut used = Use {
            shared: Shared::Table(table.to_string(), None),
            part,
            how,
            name: table.to_string(),
            is_common: true,
        };
        if let Some(column) = column {
            used.narrow(column);
        }
        used
    }

    /// Notes that the code reads the element or the row `e`.
    pub(super) fn note_element(&mut self, e: &Expr, env: &BTreeMap<String, VarInfo>, span: Span) {
        if let Some(used) = self.use_of(e, How::Reads, env) {
            self.note(used, span);
        }
    }

    /// Notes that the code takes only the `field` of the row or the element that it noted last,
    /// after the first `before` uses.
    pub(super) fn note_field_only(&mut self, before: usize, field: &str) {
        if let [.., (used, _)] = &mut self.used[before..] {
            used.narrow(field);
        }
    }

    pub(super) fn uses_so_far(&self) -> usize {
        self.used.len()
    }

    pub(super) fn note_column_change(
        &mut self,
        (table, key, field): (&str, &Expr, &str),
        env: &BTreeMap<String, VarInfo>,
        span: Span,
    ) {
        let part = Self::part_at(key, env);
        let used = Self::use_of_table(table, Some(field), part, How::Changes);
        self.note(used, span);
    }

    /// Notes a change of `part`, which has no variable of its own.
    pub(super) fn note_part_change(
        &mut self,
        part: &Expr,
        env: &BTreeMap<String, VarInfo>,
        span: Span,
    ) {
        if let Some(used) = self.use_of(part, How::Changes, env) {
            return self.note(used, span);
        }
        for root in self.roots(part, env) {
            if let Some(info) = env.get(&root.name) {
                self.note_whole((&root.name, info), How::Changes, span);
            }
        }
    }

    /// Notes what the operation `op` of `table` uses.
    pub(super) fn note_table_op(
        &mut self,
        table: &str,
        op: &builtins::Op,
        args: &[CallArg],
        span: Span,
    ) {
        let how = if op.mutates { How::Changes } else { How::Reads };
        let params = op.params.iter().zip(args);
        let columns: Vec<_> = params
            .filter_map(|(param, arg)| match &arg.expr {
                Expr::Var(column, _) if *param == "Column" => Some(column),
                _ => None,
            })
            .collect();
        if columns.is_empty() {
            let part = if op.name == "len" {
                Part::Length
            } else {
                Part::Any
            };
            self.note(Self::use_of_table(table, None, part, how), span);
        }
        for (nth, column) in columns.into_iter().enumerate() {
            // Only the first one gets new values.
            let how = if nth == 0 { how } else { How::Reads };
            let used = Self::use_of_table(table, Some(column), Part::Any, how);
            self.note(used, span);
        }
    }

    /// What something with only a signature does, if that has these `uses`: it can change each
    /// table in them.
    pub(super) fn facts_of_signature<'u>(
        &self,
        uses: impl IntoIterator<Item = &'u String>,
    ) -> ClosureFacts {
        let uses: BTreeSet<_> = uses.into_iter().cloned().collect();
        let tables = uses.iter().filter(|e| self.tables.contains_key(*e));
        let changed = |table: &String| Self::use_of_table(table, None, Part::Any, How::Changes);
        let can_start_tasks = uses.contains("Task");
        let in_tasks = uses.iter().filter(|_| can_start_tasks);
        ClosureFacts {
            used: tables.map(changed).collect(),
            performs: in_tasks.map(|effect| (effect.clone(), By::Task)).collect(),
            uses,
            ..ClosureFacts::default()
        }
    }

    /// What `callee`, called `name` here, does.
    pub(super) fn facts_of_fn(&mut self, name: &str, callee: &FnDef) -> ClosureFacts {
        let mut facts = self.facts_of_signature(&callee.uses);
        facts.performs = Self::performs_of_fn(callee);
        if self.notes_uses() {
            let tables = std::mem::take(&mut facts.used).into_iter();
            let as_it_does = |mut used: Use| {
                if !self.changes_table(name, callee, |table| table == used.name) {
                    used.how = How::Reads;
                }
                used
            };
            facts.used = tables.map(as_it_does).collect();
        }
        facts
    }

    /// Checks the `body` of a `par_for`, whose turns have the variable `var` and add up `sum`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn check_turns(
        &mut self,
        (var, info): (&str, VarInfo),
        body: &Block,
        sum: Option<&str>,
        f: &FnDef,
        active_tier: Tier,
        env: &BTreeMap<String, VarInfo>,
        span: Span,
    ) {
        let turn = info.binding_id;
        let mut body_env = env.clone();
        self.bind(&mut body_env, var, info, f, span);
        let mut used = self.at_the_same_time(|checker| {
            checker.in_body(Body::Turn, |checker| {
                checker.check_block(body, f, active_tier, &mut body_env, None);
            });
        });
        let sum = sum.and_then(|name| Some((name, env.get(name)?)));
        if let Some(sum) = sum {
            self.note_new_value(sum, span);
        }
        // Each turn has its own variables, and each thread its own sum.
        let sum = sum.map(|(_, info)| info.binding_id);
        used.retain(|(used, _)| match used.shared {
            Shared::Variable(var) => var < turn && Some(var) != sum && used.how != How::Moves,
            Shared::Table(..) => true,
        });

        // What the turns change, and whether each turn changes only its own part of it.
        let mut changed: BTreeMap<&Shared, bool> = BTreeMap::new();
        let mut races = Vec::new();
        for (used, span) in used.iter().filter(|(used, _)| used.changes()) {
            let is_its_own = used.part == Part::At(turn);
            if used.is_direct() && !is_its_own {
                races.push((used, *span));
            } else {
                *changed.entry(&used.shared).or_insert(true) &= is_its_own;
            }
        }
        for (used, span) in used.iter().filter(|(used, _)| used.how == How::Reads) {
            let mut changes = changed.iter().filter(|(s, _)| s.overlaps(&used.shared));
            let is_apart = match used.part == Part::Length || used.part == Part::At(turn) {
                true => changes.all(|(_, is_its_own)| *is_its_own),
                false => changes.next().is_none(),
            };
            if used.is_common && !is_apart {
                races.push((used, *span));
            }
        }
        let mut reported = BTreeSet::new();
        for (used, span) in races {
            if reported.insert((&used.shared, span.place())) {
                self.refuse_turn(var, used, f, span);
            }
        }
    }

    fn refuse_turn(&mut self, turn: &str, used: &Use, f: &FnDef, span: Span) {
        let name = &used.name;
        let own = match &used.shared {
            Shared::Variable(_) => format!("`{name}[{turn}] = ..`"),
            Shared::Table(table, column) => {
                let column = column.as_deref().unwrap_or("column");
                format!("`{table}[{turn}].{column}`")
            }
        };
        let (message, advice) = match used.changes() {
            true => (
                format!(
                    "each turn of this `par_for` can change '{name}' while another one uses it"
                ),
                [
                    format!("let each turn change only what is its own, as in {own}"),
                    "or add up with `reduce(+: sum)`, or use a `for` loop".into(),
                ],
            ),
            false => (
                format!("this turn of the `par_for` uses '{name}' while another one can change it"),
                [
                    format!("use only what this turn changes itself, as in {own}"),
                    "or let the turns change another container or column".into(),
                ],
            ),
        };
        self.error(used.race_code(), &f.name, span, message, advice.into());
    }

    /// Checks the `body` of a `spawn`, which can run at the same time as all other code.
    pub(super) fn check_task(
        &mut self,
        body: &Block,
        f: &FnDef,
        active_tier: Tier,
        env: &mut BTreeMap<String, VarInfo>,
    ) {
        let first = self.next_binding_id;
        self.tasks += 1;
        let used = self.at_the_same_time(|checker| {
            checker.in_body(Body::Unit("a task"), |checker| {
                checker.check_block(body, f, active_tier, env, None);
            });
        });
        self.tasks -= 1;
        for (used, span) in used {
            let is_outside = match used.shared {
                Shared::Variable(var) => var < first,
                Shared::Table(..) => true,
            };
            if !is_outside || !used.changes() || !used.is_direct() {
                continue;
            }
            let place = (span.line, span.col);
            if self.diagnostics.iter().any(|d| (d.line, d.col) == place) {
                continue;
            }
            let name = &used.name;
            self.error(
                "DATA_RACE_SPAWN_SHARED_MUT",
                &f.name,
                span,
                format!("a task cannot change '{name}', which other code can use at the same time"),
                vec![format!(
                    "send the new values over a `Channel`, and change '{name}' where they arrive"
                )],
            );
        }
    }

    /// Checks the `body` of a `parallel`. Two of its statements run at the same time if they do not
    /// name a variable that one of them changes.
    pub(super) fn check_branches(
        &mut self,
        body: &Block,
        f: &FnDef,
        active_tier: Tier,
        env: &mut BTreeMap<String, VarInfo>,
        span: Span,
    ) {
        let first = self.next_binding_id;
        let is_channel = |name: &str| {
            let ty = env.get(name).map(|info| self.resolve_alias(&info.ty));
            matches!(ty, Some(TypeExpr::Named(n)) if parse_channel_elem_ty(n).is_some())
        };
        let mut branch_of = BTreeMap::new();
        for (nth, branch) in Branch::all(body, &is_channel).iter().enumerate() {
            branch_of.extend(branch.positions().map(|position| (position, nth)));
        }
        let mut uses: Vec<BTreeSet<Use>> = Vec::new();
        let mut add = |used: Uses| uses.push(used.into_iter().map(|(used, _)| used).collect());
        for stmt in &body.stmts {
            add(self.at_the_same_time(|checker| {
                checker.check_stmt(stmt, f, active_tier, env);
            }));
        }
        let end = Block {
            stmts: Vec::new(),
            ..body.clone()
        };
        add(self.at_the_same_time(|checker| {
            checker.check_block(&end, f, active_tier, env, None);
        }));

        let end = body.stmts.len();
        for (b, later) in uses.iter().enumerate() {
            for (a, earlier) in uses[..b].iter().enumerate() {
                let in_order = branch_of.get(&a) == branch_of.get(&b);
                let is_refused = |x: &Use, y: &Use| {
                    let is_named = match x.shared {
                        Shared::Variable(var) => var < first && x.how.max(y.how) == How::Assigns,
                        Shared::Table(..) => true,
                    };
                    x.is_race(y) && (!in_order || is_named && b < end)
                };
                let mut races = earlier
                    .iter()
                    .filter_map(|x| Some((x, later.iter().find(|y| is_refused(x, y))?)));
                let Some((x, y)) = races.next() else {
                    continue;
                };
                let what = match &x.shared {
                    _ if x.name == y.name => format!("both use '{}'", x.name),
                    Shared::Table(table, _) => format!("both use '{table}'"),
                    Shared::Variable(_) => {
                        let (x, y) = (&x.name, &y.name);
                        format!("use '{x}' and '{y}', which can share storage")
                    }
                };
                self.error(
                    "DATA_RACE_CONFLICT",
                    &f.name,
                    span,
                    format!(
                        "the branches {} and {} of this `parallel` {what}, and one of them changes it",
                        a + 1,
                        b + 1,
                    ),
                    vec![format!(
                        "give each branch a value of its own, or use '{}' after the block",
                        y.name
                    )],
                );
            }
        }
    }
}

impl Use {
    /// Leaves only the column `field` of a row.
    fn narrow(&mut self, field: &str) {
        if let Shared::Table(_, column @ None) = &mut self.shared {
            *column = Some(field.to_string());
            self.name = format!("{}.{field}", self.name);
        }
    }
}
