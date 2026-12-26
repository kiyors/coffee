use super::validate::validate_owner_command;
use super::*;

impl Plan {
    /// Sort actions, exclusions, and scopes deterministically, assign canonical
    /// `ActionId`s (`a1`, `a2`, ...) while preserving dependency edges, compute
    /// a deterministic [`PlanId`], and validate all invariants.
    #[allow(clippy::too_many_arguments)]
    pub fn seal(
        command: CommandKind,
        mut scopes: Vec<Scope>,
        policy: PolicySnapshot,
        mut actions: Vec<Action>,
        mut exclusions: Vec<Exclusion>,
        warnings: Vec<Warning>,
        created_at: SystemTime,
    ) -> Result<Self, PlanError> {
        scopes.sort_by_key(|scope| scope.order_rank());
        scopes.dedup();

        actions.sort_by(|a, b| {
            action_sort_key(a)
                .cmp(&action_sort_key(b))
                .then_with(|| a.id.cmp(&b.id))
        });

        let mut id_map: BTreeMap<ActionId, ActionId> = BTreeMap::new();
        for (idx, action) in actions.iter().enumerate() {
            if id_map
                .insert(action.id.clone(), ActionId(format!("a{}", idx + 1)))
                .is_some()
            {
                return Err(PlanError::new(format!(
                    "coffee: duplicate action id `{}` in plan; ensure every discovered action has a unique id before sealing",
                    action.id
                )));
            }
        }

        for action in &mut actions {
            let orig_id = &action.id;
            let mapped_self = id_map
                .get(orig_id)
                .cloned()
                .expect("action id inserted into id_map");
            let mut remapped_deps = Vec::with_capacity(action.dependencies.len());
            for dep in &action.dependencies {
                let mapped = id_map.get(dep).ok_or_else(|| {
                    PlanError::new(format!(
                        "coffee: action `{orig_id}` depends on missing action `{dep}`; fix dependency wiring before sealing"
                    ))
                })?;
                if mapped == &mapped_self {
                    return Err(PlanError::new(format!(
                        "coffee: action `{orig_id}` depends on itself; remove the self-dependency before sealing"
                    )));
                }
                remapped_deps.push(mapped.clone());
            }
            remapped_deps.sort();
            remapped_deps.dedup();
            action.id = mapped_self;
            action.dependencies = remapped_deps;
        }

        drop(id_map);

        exclusions.sort_by(|a, b| {
            a.scope
                .order_rank()
                .cmp(&b.scope.order_rank())
                .then_with(|| a.path.cmp(&b.path))
                .then_with(|| a.reason.cmp(&b.reason))
                .then_with(|| a.detail.cmp(&b.detail))
        });

        // Compute deterministic plan ID from canonical plan content (excluding `created_at`).
        let mut plan = Self {
            schema_version: PLAN_SCHEMA_VERSION,
            id: PlanId(String::new()),
            command,
            scopes,
            policy,
            actions,
            exclusions,
            warnings,
            created_at,
        };
        plan.validate_contents()?;
        plan.id = plan.compute_id()?;
        Ok(plan)
    }

    fn compute_id(&self) -> Result<PlanId, PlanError> {
        #[derive(Serialize)]
        struct CanonicalPlan<'a> {
            schema_version: u32,
            command: CommandKind,
            scopes: &'a [Scope],
            policy: &'a PolicySnapshot,
            actions: &'a [Action],
            exclusions: &'a [Exclusion],
            warnings: &'a [Warning],
        }

        let canonical = CanonicalPlan {
            schema_version: self.schema_version,
            command: self.command,
            scopes: &self.scopes,
            policy: &self.policy,
            actions: &self.actions,
            exclusions: &self.exclusions,
            warnings: &self.warnings,
        };
        // Large plans are fingerprinted again before execution. Stream the
        // exact canonical JSON instead of allocating a second plan-sized buffer.
        let mut hasher = Sha256::new();
        serde_json::to_writer(&mut hasher, &canonical).map_err(|err| {
            PlanError::new(format!(
                "coffee: failed to serialize plan for fingerprinting: {err}; inspect non-serializable fields and retry"
            ))
        })?;
        let digest = hasher.finalize();
        let mut hex = String::with_capacity(16);
        for byte in &digest[..8] {
            use fmt::Write;
            let _ = write!(&mut hex, "{byte:02x}");
        }
        Ok(PlanId(format!("plan-{hex}")))
    }

    /// Verify all plan invariants: schema version, deterministic order, scope
    /// membership, strict root containment, owner-command restrictions, unique
    /// IDs, and acyclic dependencies.
    /// Validate plan schema, invariants, and sealed digest integrity, returning
    /// the deterministic topological execution order so callers avoid running
    /// validation and sorting separately.
    pub fn validate_and_order(&self) -> Result<Vec<usize>, PlanError> {
        if self.id.0.is_empty() {
            return Err(PlanError::new(
                "coffee: sealed plan is missing its digest id; rerun discovery before executing",
            ));
        }
        let order = self.validate_contents()?;
        if self.compute_id()? != self.id {
            return Err(PlanError::new(
                "coffee: sealed plan changed; rerun discovery before executing",
            ));
        }
        Ok(order)
    }

    /// Validate plan schema, invariants, and sealed digest integrity.
    pub fn validate(&self) -> Result<(), PlanError> {
        let _ = self.validate_and_order()?;
        Ok(())
    }

    fn validate_contents(&self) -> Result<Vec<usize>, PlanError> {
        if self.schema_version != PLAN_SCHEMA_VERSION {
            return Err(PlanError::new(format!(
                "coffee: unsupported plan schema version {}; expected {PLAN_SCHEMA_VERSION}",
                self.schema_version
            )));
        }

        // Scopes must be unique and sorted by order_rank.
        for pair in self.scopes.windows(2) {
            if pair[0].order_rank() >= pair[1].order_rank() {
                return Err(PlanError::new(
                    "coffee: plan scopes are not sorted and deduplicated; build plans with `Plan::seal`",
                ));
            }
        }
        let scope_set: BTreeSet<Scope> = self.scopes.iter().copied().collect();

        // Check unique IDs, deterministic order, scope membership, containment, and owner contract.
        let mut id_to_index: BTreeMap<&ActionId, usize> = BTreeMap::new();
        for (idx, action) in self.actions.iter().enumerate() {
            if id_to_index.insert(&action.id, idx).is_some() {
                return Err(PlanError::new(format!(
                    "coffee: duplicate action id `{}` in plan; build plans with `Plan::seal`",
                    action.id
                )));
            }
            if !scope_set.contains(&action.scope) {
                return Err(PlanError::new(format!(
                    "coffee: action `{}` uses scope `{}` which is not in the plan scopes",
                    action.id,
                    action.scope.as_str()
                )));
            }
            if idx > 0 && action_sort_key(&self.actions[idx - 1]) > action_sort_key(action) {
                return Err(PlanError::new(
                    "coffee: plan actions are not in deterministic scope/path order; build plans with `Plan::seal`",
                ));
            }

            if !matches!(action.sink, Sink::OwnerCommand { .. })
                && !action.target.is_strictly_beneath_root()
            {
                return Err(PlanError::new(format!(
                    "coffee: action `{}` target `{}` is not strictly beneath root `{}`; targets may never equal or escape their root",
                    action.id,
                    action.target.relative.display(),
                    action.target.root.display()
                )));
            }

            if let Sink::OwnerCommand { ref program } = action.sink {
                let owner = action.owner.as_ref().ok_or_else(|| {
                    PlanError::new(format!(
                        "coffee: action `{}` uses an owner-command sink without an `OwnerCommand` contract",
                        action.id
                    ))
                })?;
                if &owner.program != program {
                    return Err(PlanError::new(format!(
                        "coffee: action `{}` sink program `{}` does not match owner command `{}`",
                        action.id,
                        program.display(),
                        owner.program.display()
                    )));
                }
                validate_owner_command(owner, &action.id)?;
            } else if let Some(ref owner) = action.owner {
                validate_owner_command(owner, &action.id)?;
            }

            if matches!(
                action.sink,
                Sink::DirectDelete | Sink::Trash | Sink::NixUnlink
            ) && action.guards.is_empty()
            {
                return Err(PlanError::new(format!(
                    "coffee: mutating action `{}` has no passed safety guards recorded; record guard evidence before sealing",
                    action.id
                )));
            }
        }

        // Verify all dependencies exist and graph is acyclic.
        self.order_with_index(&id_to_index)
    }

    /// Return action indices ordered so every dependency precedes its dependents,
    /// breaking ties by the plan's deterministic action order.
    pub fn execution_order(&self) -> Result<Vec<usize>, PlanError> {
        let mut id_to_idx: BTreeMap<&ActionId, usize> = BTreeMap::new();
        for (idx, action) in self.actions.iter().enumerate() {
            id_to_idx.insert(&action.id, idx);
        }

        self.order_with_index(&id_to_idx)
    }

    fn order_with_index(
        &self,
        id_to_idx: &BTreeMap<&ActionId, usize>,
    ) -> Result<Vec<usize>, PlanError> {
        let n = self.actions.len();
        if self.actions.iter().all(|a| a.dependencies.is_empty()) {
            return Ok((0..n).collect());
        }
        let mut indegree = vec![0usize; n];
        let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); n];

        for (idx, action) in self.actions.iter().enumerate() {
            for dep_id in &action.dependencies {
                let &dep_idx = id_to_idx.get(dep_id).ok_or_else(|| {
                    PlanError::new(format!(
                        "coffee: action `{}` depends on missing action `{dep_id}`",
                        action.id
                    ))
                })?;
                if dep_idx == idx {
                    return Err(PlanError::new(format!(
                        "coffee: action `{}` depends on itself",
                        action.id
                    )));
                }
                indegree[idx] += 1;
                dependents[dep_idx].push(idx);
            }
        }

        let mut ready: BTreeSet<usize> = indegree
            .iter()
            .enumerate()
            .filter_map(|(idx, &deg)| (deg == 0).then_some(idx))
            .collect();

        let mut order = Vec::with_capacity(n);
        while let Some(idx) = ready.pop_first() {
            order.push(idx);
            for &dep in &dependents[idx] {
                indegree[dep] -= 1;
                if indegree[dep] == 0 {
                    ready.insert(dep);
                }
            }
        }

        if order.len() != n {
            return Err(PlanError::new(
                "coffee: plan contains a dependency cycle; break the cycle before executing",
            ));
        }
        Ok(order)
    }

    /// Return the first unsatisfied dependency reason if `action` cannot run given `outcomes`.
    pub fn blocked_by_dependency(
        &self,
        action: &Action,
        outcomes: &BTreeMap<ActionId, Outcome>,
    ) -> Option<String> {
        for dep in &action.dependencies {
            match outcomes.get(dep) {
                Some(outcome) if outcome.succeeded() => {}
                Some(_) => {
                    return Some(format!("dependency `{dep}` did not succeed"));
                }
                None => {
                    return Some(format!("dependency `{dep}` has not completed"));
                }
            }
        }
        None
    }
}
