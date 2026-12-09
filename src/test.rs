#![cfg(test)]

use super::*;
use soroban_sdk::{testutils::Address as _, token, Address, Env, IntoVal, Vec};

#[contract]
pub struct MockStrategyContract;

#[contractimpl]
impl MockStrategyContract {
    /// Returns principal + profit (when `profit_delta > 0`) or leaks funds (when `profit_delta < 0`).
    pub fn run_trade(env: Env, token: Address, vault: Address, return_amount: i128) {
        let strat = env.current_contract_address();
        if return_amount > 0 {
            token::Client::new(&env, &token).transfer(&strat, &vault, &return_amount);
        }
    }
}

fn setup_vault(
    env: &Env,
) -> (
    ProfitInvariantVaultContractClient<'static>,
    Address, // strategy contract
    Address, // token
    Address, // owner
    Address, // agent
) {
    env.mock_all_auths();
    let vault_id = env.register(ProfitInvariantVaultContract, ());
    let client = ProfitInvariantVaultContractClient::new(env, &vault_id);

    let strat_id = env.register(MockStrategyContract, ());
    let token_admin = Address::generate(env);
    let token_addr = env.register_stellar_asset_contract_v2(token_admin).address();

    let owner = Address::generate(env);
    let agent = Address::generate(env);

    // Mint liquidity to owner and pre-fund strategy pool to simulate market DEX profits
    let asset = token::StellarAssetClient::new(env, &token_addr);
    asset.mint(&owner, &500_000_000);
    asset.mint(&strat_id, &100_000_000);

    (client, strat_id, token_addr, owner, agent)
}

#[test]
fn test_profitable_strategy_settles_and_compounds_vault() {
    let env = Env::default();
    let (vault, strat_id, token_addr, owner, agent) = setup_vault(&env);
    let token_client = token::Client::new(&env, &token_addr);

    // Owner deposits 10 XLM, requiring >= 0.05 XLM (500_000 stroops) profit per guarded run
    vault.deposit_vault(&owner, &agent, &token_addr, &100_000_000, &500_000);

    // Strategy borrows 5 XLM and returns 5.20 XLM (+2_000_000 stroops profit)
    let mut args: Vec<Val> = Vec::new(&env);
    args.push_back(token_addr.into_val(&env));
    args.push_back(vault.address.into_val(&env));
    args.push_back(52_000_000i128.into_val(&env));

    let net_profit = vault.execute_guarded(
        &owner,
        &agent,
        &token_addr,
        &strat_id,
        &symbol_short!("run_trade"),
        &args,
        &50_000_000,
    );

    assert_eq!(net_profit, 2_000_000);
    assert_eq!(token_client.balance(&vault.address), 102_000_000);

    let state = vault.get_vault(&owner, &agent, &token_addr).unwrap();
    assert_eq!(state.allocated_stroops, 102_000_000);
    assert_eq!(state.cumulative_profit_stroops, 2_000_000);
    assert_eq!(state.total_profitable_runs, 1);
}

#[test]
fn test_losing_trade_atomically_reverts_preserving_100pct_principal() {
    let env = Env::default();
    let (vault, strat_id, token_addr, owner, agent) = setup_vault(&env);
    let token_client = token::Client::new(&env, &token_addr);

    vault.deposit_vault(&owner, &agent, &token_addr, &100_000_000, &500_000);

    // Strategy borrows 5 XLM and tries to return only 4 XLM (-1 XLM loss!)
    let mut args: Vec<Val> = Vec::new(&env);
    args.push_back(token_addr.into_val(&env));
    args.push_back(vault.address.into_val(&env));
    args.push_back(40_000_000i128.into_val(&env));

    let res = vault.try_execute_guarded(
        &owner,
        &agent,
        &token_addr,
        &strat_id,
        &symbol_short!("run_trade"),
        &args,
        &50_000_000,
    );

    // Must fail with Error(Contract, #5) ProfitInvariantViolated and leave vault 100% intact!
    assert!(res.is_err());
    assert_eq!(token_client.balance(&vault.address), 100_000_000);
    assert_eq!(
        vault.get_vault(&owner, &agent, &token_addr).unwrap().allocated_stroops,
        100_000_000
    );
}

#[test]
#[should_panic(expected = "Error(Contract, #4)")]
fn test_owner_can_freeze_and_withdraw_safely() {
    let env = Env::default();
    let (vault, strat_id, token_addr, owner, agent) = setup_vault(&env);
    let token_client = token::Client::new(&env, &token_addr);

    vault.deposit_vault(&owner, &agent, &token_addr, &100_000_000, &100_000);
    vault.withdraw_vault(&owner, &agent, &token_addr, &40_000_000);
    assert_eq!(token_client.balance(&vault.address), 60_000_000);

    vault.set_frozen(&owner, &agent, &token_addr, &true);

    let mut args: Vec<Val> = Vec::new(&env);
    args.push_back(token_addr.into_val(&env));
    args.push_back(vault.address.into_val(&env));
    args.push_back(20_000_000i128.into_val(&env));

    vault.execute_guarded(
        &owner,
        &agent,
        &token_addr,
        &strat_id,
        &symbol_short!("run_trade"),
        &args,
        &10_000_000,
    );
}

#[contract]
pub struct MockReentrantStrategyContract;

#[contractimpl]
impl MockReentrantStrategyContract {
    /// Attempts a nested `execute_guarded` call back into the vault to trigger `ReentrancyLocked`.
    pub fn reenter(
        env: Env,
        vault: Address,
        owner: Address,
        agent: Address,
        token: Address,
    ) {
        let vault_client = ProfitInvariantVaultContractClient::new(&env, &vault);
        let self_addr = env.current_contract_address();
        let nested_args: Vec<Val> = Vec::new(&env);
        vault_client.execute_guarded(
            &owner,
            &agent,
            &token,
            &self_addr,
            &symbol_short!("noop"),
            &nested_args,
            &0,
        );
    }

    pub fn noop(_env: Env) {}
}

#[test]
fn test_reentrant_execute_guarded_triggers_reentrancy_locked() {
    let env = Env::default();
    let (vault, _, token_addr, owner, agent) = setup_vault(&env);
    let token_client = token::Client::new(&env, &token_addr);
    let reentrant_id = env.register(MockReentrantStrategyContract, ());

    vault.deposit_vault(&owner, &agent, &token_addr, &100_000_000, &100_000);

    let mut args: Vec<Val> = Vec::new(&env);
    args.push_back(vault.address.into_val(&env));
    args.push_back(owner.into_val(&env));
    args.push_back(agent.into_val(&env));
    args.push_back(token_addr.into_val(&env));

    let res = vault.try_execute_guarded(
        &owner,
        &agent,
        &token_addr,
        &reentrant_id,
        &symbol_short!("reenter"),
        &args,
        &10_000_000,
    );

    assert!(res.is_err());
    // Atomic rollback preserves full principal and resets reentrancy lock.
    assert_eq!(token_client.balance(&vault.address), 100_000_000);
    let state = vault.get_vault(&owner, &agent, &token_addr).unwrap();
    assert_eq!(state.allocated_stroops, 100_000_000);
    assert!(!state.executing);
}

#[test]
fn test_reentrancy_locked_flag_returns_reentrancy_locked_error() {
    let env = Env::default();
    let (vault, strat_id, token_addr, owner, agent) = setup_vault(&env);

    vault.deposit_vault(&owner, &agent, &token_addr, &100_000_000, &100_000);

    // Simulate active execution lock directly in persistent storage to verify contract-level Error::ReentrancyLocked (#6).
    let key = DataKey::Vault(owner.clone(), agent.clone(), token_addr.clone());
    env.as_contract(&vault.address, || {
        let mut policy: VaultPolicy = env.storage().persistent().get(&key).unwrap();
        policy.executing = true;
        env.storage().persistent().set(&key, &policy);
    });

    let args: Vec<Val> = Vec::new(&env);
    let res = vault.try_execute_guarded(
        &owner,
        &agent,
        &token_addr,
        &strat_id,
        &symbol_short!("run_trade"),
        &args,
        &10_000_000,
    );
    assert_eq!(res, Err(Ok(Error::ReentrancyLocked)));
}

#[test]
fn test_frozen_vault_returns_vault_frozen_error() {
    let env = Env::default();
    let (vault, strat_id, token_addr, owner, agent) = setup_vault(&env);

    vault.deposit_vault(&owner, &agent, &token_addr, &100_000_000, &100_000);
    vault.set_frozen(&owner, &agent, &token_addr, &true);

    let mut args: Vec<Val> = Vec::new(&env);
    args.push_back(token_addr.into_val(&env));
    args.push_back(vault.address.into_val(&env));
    args.push_back(20_000_000i128.into_val(&env));

    let res = vault.try_execute_guarded(
        &owner,
        &agent,
        &token_addr,
        &strat_id,
        &symbol_short!("run_trade"),
        &args,
        &10_000_000,
    );
    assert_eq!(res, Err(Ok(Error::VaultFrozen)));
}

#[test]
fn test_withdraw_exceeding_allocated_returns_insufficient_vault_balance() {
    let env = Env::default();
    let (vault, _, token_addr, owner, agent) = setup_vault(&env);

    vault.deposit_vault(&owner, &agent, &token_addr, &100_000_000, &100_000);

    let res = vault.try_withdraw_vault(&owner, &agent, &token_addr, &100_000_001);
    assert_eq!(res, Err(Ok(Error::InsufficientVaultBalance)));
    assert_eq!(
        vault.get_vault(&owner, &agent, &token_addr).unwrap().allocated_stroops,
        100_000_000
    );
}

#[test]
fn test_execute_guarded_advance_exceeding_allocated_returns_insufficient_vault_balance() {
    let env = Env::default();
    let (vault, strat_id, token_addr, owner, agent) = setup_vault(&env);

    vault.deposit_vault(&owner, &agent, &token_addr, &100_000_000, &100_000);

    let args: Vec<Val> = Vec::new(&env);
    let res = vault.try_execute_guarded(
        &owner,
        &agent,
        &token_addr,
        &strat_id,
        &symbol_short!("run_trade"),
        &args,
        &100_000_001,
    );
    assert_eq!(res, Err(Ok(Error::InsufficientVaultBalance)));
}

#[test]
fn test_negative_min_profit_rejected_with_invalid_min_profit() {
    let env = Env::default();
    let (vault, _, token_addr, owner, agent) = setup_vault(&env);

    let res = vault.try_deposit_vault(&owner, &agent, &token_addr, &100_000_000, &-1);
    assert_eq!(res, Err(Ok(Error::InvalidMinProfit)));
    assert!(vault.get_vault(&owner, &agent, &token_addr).is_none());
}
