#![no_std]
use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, contractmeta, contracttype, symbol_short, token,
    Address, Env, Symbol, Val, Vec,
};

contractmeta!(
    key = "source",
    val = "https://github.com/SorobanAgents/soroban-profit-invariant-vault"
);
contractmeta!(key = "author", val = "SparkyPunk <sparkysolutions10@gmail.com>");

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    VaultAlreadyExists = 1,
    VaultNotFound = 2,
    InvalidAmount = 3,
    VaultFrozen = 4,
    ProfitInvariantViolated = 5,
    ReentrancyLocked = 6,
    InsufficientVaultBalance = 7,
    InvalidMinProfit = 8,
    HurdleUpdateNotPending = 9,
    HurdleTimelockActive = 10,
}

/// Default timelock delay (in seconds) before a scheduled hurdle update can be applied.
pub const HURDLE_TIMELOCK_SECONDS: u64 = 3_600;

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PendingHurdleUpdate {
    pub new_min_profit_stroops: i128,
    pub execute_after: u64,
}

#[contractevent(topics = ["vault", "paused"])]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VaultPauseToggled {
    pub owner: Address,
    pub agent: Address,
    pub paused: bool,
}

#[contractevent(topics = ["vault", "hrd_sch"])]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HurdleUpdateScheduled {
    pub owner: Address,
    pub agent: Address,
    pub token: Address,
    pub new_min_profit_stroops: i128,
    pub execute_after: u64,
}

#[contractevent(topics = ["vault", "hrd_app"])]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HurdleUpdateApplied {
    pub owner: Address,
    pub agent: Address,
    pub token: Address,
    pub new_min_profit_stroops: i128,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VaultPolicy {
    pub owner: Address,
    pub agent: Address,
    pub token: Address,
    pub allocated_stroops: i128,
    pub min_profit_stroops: i128,
    pub cumulative_profit_stroops: i128,
    pub total_profitable_runs: u32,
    pub frozen: bool,
    pub executing: bool,
}

#[contracttype]
pub enum DataKey {
    Vault(Address, Address, Address), // (owner, agent, token)
    AgentPaused(Address, Address),    // (owner, agent)
    PendingHurdle(Address, Address, Address), // (owner, agent, token)
}

const VAULT_EVENT: Symbol = symbol_short!("vault");

#[contract]
pub struct ProfitInvariantVaultContract;

#[contractimpl]
impl ProfitInvariantVaultContract {
    /// Deposit SEP-41 liquidity into a profit-invariant vault assigned to an AI agent.
    /// Any strategy executed by `agent` MUST return `>= before_balance + min_profit_stroops`
    /// or Soroban atomically reverts the entire transaction.
    pub fn deposit_vault(
        env: Env,
        owner: Address,
        agent: Address,
        token: Address,
        amount: i128,
        min_profit_stroops: i128,
    ) -> Result<(), Error> {
        owner.require_auth();

        if amount <= 0 {
            return Err(Error::InvalidAmount);
        }
        if min_profit_stroops < 0 {
            return Err(Error::InvalidMinProfit);
        }

        let key = DataKey::Vault(owner.clone(), agent.clone(), token.clone());
        let mut policy = match env.storage().persistent().get::<DataKey, VaultPolicy>(&key) {
            Some(mut existing) => {
                existing.allocated_stroops = existing
                    .allocated_stroops
                    .checked_add(amount)
                    .ok_or(Error::InvalidAmount)?;
                existing.min_profit_stroops = min_profit_stroops;
                existing
            }
            None => VaultPolicy {
                owner: owner.clone(),
                agent: agent.clone(),
                token: token.clone(),
                allocated_stroops: amount,
                min_profit_stroops,
                cumulative_profit_stroops: 0,
                total_profitable_runs: 0,
                frozen: false,
                executing: false,
            },
        };
        policy.frozen = false;
        env.storage().persistent().set(&key, &policy);

        let vault = env.current_contract_address();
        token::Client::new(&env, &token).transfer(&owner, &vault, &amount);

        env.events()
            .publish((VAULT_EVENT, symbol_short!("deposit")), (owner, agent, amount));
        Ok(())
    }

    /// Execute an external strategy/DEX contract with an unbreakable on-chain post-condition:
    /// `after_vault_balance >= before_vault_balance + policy.min_profit_stroops`.
    /// On ANY shortfall, returns Err(ProfitInvariantViolated) so Soroban reverts the entire trade.
    pub fn execute_guarded(
        env: Env,
        owner: Address,
        agent: Address,
        token: Address,
        target_contract: Address,
        fn_name: Symbol,
        args: Vec<Val>,
        advance_amount: i128,
    ) -> Result<i128, Error> {
        agent.require_auth();

        if advance_amount < 0 {
            return Err(Error::InvalidAmount);
        }

        let key = DataKey::Vault(owner.clone(), agent.clone(), token.clone());
        let mut policy: VaultPolicy = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(Error::VaultNotFound)?;

        let agent_paused = env
            .storage()
            .persistent()
            .get::<DataKey, bool>(&DataKey::AgentPaused(owner.clone(), agent.clone()))
            .unwrap_or(false);
        if policy.frozen || agent_paused {
            return Err(Error::VaultFrozen);
        }
        if policy.executing {
            return Err(Error::ReentrancyLocked);
        }
        if advance_amount > policy.allocated_stroops {
            return Err(Error::InsufficientVaultBalance);
        }

        let vault = env.current_contract_address();
        let token_client = token::Client::new(&env, &token);
        let before_bal = token_client.balance(&vault);

        // Engage reentrancy lock before external cross-contract invocation.
        policy.executing = true;
        env.storage().persistent().set(&key, &policy);

        if advance_amount > 0 {
            token_client.transfer(&vault, &target_contract, &advance_amount);
        }

        let _: Val = env.invoke_contract(&target_contract, &fn_name, args);

        let after_bal = token_client.balance(&vault);
        let net_delta = after_bal - before_bal;

        // Post-condition invariant: if profit < minimum required profit, revert entire tx atomically.
        if net_delta < policy.min_profit_stroops {
            return Err(Error::ProfitInvariantViolated);
        }

        policy.executing = false;
        policy.allocated_stroops = policy
            .allocated_stroops
            .checked_add(net_delta)
            .ok_or(Error::InvalidAmount)?;
        policy.cumulative_profit_stroops = policy
            .cumulative_profit_stroops
            .checked_add(net_delta)
            .ok_or(Error::InvalidAmount)?;
        policy.total_profitable_runs += 1;
        env.storage().persistent().set(&key, &policy);

        env.events().publish(
            (VAULT_EVENT, symbol_short!("settled")),
            (agent, target_contract, net_delta),
        );

        Ok(net_delta)
    }

    /// Withdraw vault principal & profits back to the human owner.
    pub fn withdraw_vault(
        env: Env,
        owner: Address,
        agent: Address,
        token: Address,
        amount: i128,
    ) -> Result<(), Error> {
        owner.require_auth();

        if amount <= 0 {
            return Err(Error::InvalidAmount);
        }

        let key = DataKey::Vault(owner.clone(), agent.clone(), token.clone());
        let mut policy: VaultPolicy = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(Error::VaultNotFound)?;

        if amount > policy.allocated_stroops {
            return Err(Error::InsufficientVaultBalance);
        }

        policy.allocated_stroops -= amount;
        env.storage().persistent().set(&key, &policy);

        let vault = env.current_contract_address();
        token::Client::new(&env, &token).transfer(&vault, &owner, &amount);

        env.events()
            .publish((VAULT_EVENT, symbol_short!("withdraw")), (owner, agent, amount));
        Ok(())
    }

    /// Emergency freeze/unfreeze by vault owner.
    pub fn set_frozen(
        env: Env,
        owner: Address,
        agent: Address,
        token: Address,
        frozen: bool,
    ) -> Result<(), Error> {
        owner.require_auth();

        let key = DataKey::Vault(owner, agent, token);
        let mut policy: VaultPolicy = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(Error::VaultNotFound)?;

        policy.frozen = frozen;
        env.storage().persistent().set(&key, &policy);
        Ok(())
    }


    /// Emergency circuit-breaker pause/unpause for an agent across all vaults owned by `owner`.
    /// When paused, `execute_guarded` rejects all executions while `withdraw_vault` remains available.
    pub fn set_vault_paused(
        env: Env,
        owner: Address,
        agent: Address,
        paused: bool,
    ) -> Result<(), Error> {
        owner.require_auth();

        let key = DataKey::AgentPaused(owner.clone(), agent.clone());
        env.storage().persistent().set(&key, &paused);
        VaultPauseToggled {
            owner,
            agent,
            paused,
        }
        .publish(&env);
        Ok(())
    }

    /// Returns whether the emergency circuit-breaker pause is active for `(owner, agent)`.
    pub fn is_vault_paused(env: Env, owner: Address, agent: Address) -> bool {
        env.storage()
            .persistent()
            .get::<DataKey, bool>(&DataKey::AgentPaused(owner, agent))
            .unwrap_or(false)
    }

    /// Schedule a time-locked minimum profit hurdle update for an existing vault.
    pub fn schedule_hurdle_update(
        env: Env,
        owner: Address,
        agent: Address,
        token: Address,
        new_min_profit_stroops: i128,
    ) -> Result<u64, Error> {
        owner.require_auth();

        if new_min_profit_stroops < 0 {
            return Err(Error::InvalidMinProfit);
        }

        let vault_key = DataKey::Vault(owner.clone(), agent.clone(), token.clone());
        if !env.storage().persistent().has(&vault_key) {
            return Err(Error::VaultNotFound);
        }

        let execute_after = env
            .ledger()
            .timestamp()
            .saturating_add(HURDLE_TIMELOCK_SECONDS);
        let pending = PendingHurdleUpdate {
            new_min_profit_stroops,
            execute_after,
        };
        env.storage()
            .persistent()
            .set(&DataKey::PendingHurdle(owner.clone(), agent.clone(), token.clone()), &pending);

        HurdleUpdateScheduled {
            owner,
            agent,
            token,
            new_min_profit_stroops,
            execute_after,
        }
        .publish(&env);
        Ok(execute_after)
    }

    /// Apply a previously scheduled hurdle update once its timelock has elapsed.
    pub fn apply_hurdle_update(
        env: Env,
        owner: Address,
        agent: Address,
        token: Address,
    ) -> Result<i128, Error> {
        owner.require_auth();

        let pending_key = DataKey::PendingHurdle(owner.clone(), agent.clone(), token.clone());
        let pending: PendingHurdleUpdate = env
            .storage()
            .persistent()
            .get(&pending_key)
            .ok_or(Error::HurdleUpdateNotPending)?;

        if env.ledger().timestamp() < pending.execute_after {
            return Err(Error::HurdleTimelockActive);
        }

        let vault_key = DataKey::Vault(owner.clone(), agent.clone(), token.clone());
        let mut policy: VaultPolicy = env
            .storage()
            .persistent()
            .get(&vault_key)
            .ok_or(Error::VaultNotFound)?;

        policy.min_profit_stroops = pending.new_min_profit_stroops;
        env.storage().persistent().set(&vault_key, &policy);
        env.storage().persistent().remove(&pending_key);

        HurdleUpdateApplied {
            owner,
            agent,
            token,
            new_min_profit_stroops: pending.new_min_profit_stroops,
        }
        .publish(&env);
        Ok(pending.new_min_profit_stroops)
    }

    /// Query any pending time-locked hurdle update for a vault.
    pub fn get_pending_hurdle(
        env: Env,
        owner: Address,
        agent: Address,
        token: Address,
    ) -> Option<PendingHurdleUpdate> {
        env.storage()
            .persistent()
            .get(&DataKey::PendingHurdle(owner, agent, token))
    }

    /// Query current vault policy and profit metrics.
    pub fn get_vault(env: Env, owner: Address, agent: Address, token: Address) -> Option<VaultPolicy> {
        env.storage()
            .persistent()
            .get(&DataKey::Vault(owner, agent, token))
    }
}

#[cfg(test)]
mod test;
