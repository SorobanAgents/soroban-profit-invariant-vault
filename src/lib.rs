#![no_std]
use soroban_sdk::{
    contract, contracterror, contractimpl, contractmeta, contracttype, symbol_short, token,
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

        if policy.frozen {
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

    /// Update `min_profit_stroops` hurdle on an existing vault without requiring an additional deposit.
    /// Guarded by `owner.require_auth()` and rejects negative hurdles with `Error::InvalidMinProfit`.
    pub fn update_min_profit(
        env: Env,
        owner: Address,
        agent: Address,
        token: Address,
        min_profit_stroops: i128,
    ) -> Result<(), Error> {
        owner.require_auth();

        if min_profit_stroops < 0 {
            return Err(Error::InvalidMinProfit);
        }

        let key = DataKey::Vault(owner.clone(), agent.clone(), token);
        let mut policy: VaultPolicy = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(Error::VaultNotFound)?;

        policy.min_profit_stroops = min_profit_stroops;
        env.storage().persistent().set(&key, &policy);

        env.events().publish(
            (VAULT_EVENT, symbol_short!("hurdle")),
            (owner, agent, min_profit_stroops),
        );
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

    /// Query current vault policy and profit metrics.
    pub fn get_vault(env: Env, owner: Address, agent: Address, token: Address) -> Option<VaultPolicy> {
        env.storage()
            .persistent()
            .get(&DataKey::Vault(owner, agent, token))
    }
}

#[cfg(test)]
mod test;
