#![cfg(test)]

use super::*;
use soroban_sdk::{testutils::{Address as _, Ledger}, token, Address, Env, IntoVal, Vec};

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

#[test]
fn test_set_vault_paused_blocks_execute_guarded_and_allows_withdraw() {
    let env = Env::default();
    let (vault, strat_id, token_addr, owner, agent) = setup_vault(&env);
    let token_client = token::Client::new(&env, &token_addr);

    vault.deposit_vault(&owner, &agent, &token_addr, &100_000_000, &500_000);
    assert!(!vault.is_vault_paused(&owner, &agent));

    vault.set_vault_paused(&owner, &agent, &true);
    assert!(vault.is_vault_paused(&owner, &agent));

    let mut args: Vec<Val> = Vec::new(&env);
    args.push_back(token_addr.into_val(&env));
    args.push_back(vault.address.into_val(&env));
    args.push_back(52_000_000i128.into_val(&env));

    // Execution must be rejected while paused
    let res = vault.try_execute_guarded(
        &owner,
        &agent,
        &token_addr,
        &strat_id,
        &symbol_short!("run_trade"),
        &args,
        &50_000_000,
    );
    assert_eq!(res, Err(Ok(Error::VaultFrozen)));

    // Owner withdrawal must still succeed while paused
    vault.withdraw_vault(&owner, &agent, &token_addr, &60_000_000);
    assert_eq!(token_client.balance(&vault.address), 40_000_000);
    assert_eq!(
        vault.get_vault(&owner, &agent, &token_addr).unwrap().allocated_stroops,
        40_000_000
    );

    // Unpausing restores execution
    vault.set_vault_paused(&owner, &agent, &false);
    assert!(!vault.is_vault_paused(&owner, &agent));

    let mut args2: Vec<Val> = Vec::new(&env);
    args2.push_back(token_addr.into_val(&env));
    args2.push_back(vault.address.into_val(&env));
    args2.push_back(12_000_000i128.into_val(&env));

    let profit = vault.execute_guarded(
        &owner,
        &agent,
        &token_addr,
        &strat_id,
        &symbol_short!("run_trade"),
        &args2,
        &10_000_000,
    );
    assert_eq!(profit, 2_000_000);
}

#[test]
fn test_timelocked_hurdle_update_enforces_delay_and_applies() {
    let env = Env::default();
    env.ledger().set_timestamp(10_000);
    let (vault, _strat_id, token_addr, owner, agent) = setup_vault(&env);

    vault.deposit_vault(&owner, &agent, &token_addr, &100_000_000, &500_000);

    // Negative hurdle rejected
    assert_eq!(
        vault.try_schedule_hurdle_update(&owner, &agent, &token_addr, &-1),
        Err(Ok(Error::InvalidMinProfit))
    );

    // Schedule hurdle update to 1_500_000 stroops
    let execute_after = vault.schedule_hurdle_update(&owner, &agent, &token_addr, &1_500_000);
    assert_eq!(execute_after, 10_000 + HURDLE_TIMELOCK_SECONDS);

    let pending = vault.get_pending_hurdle(&owner, &agent, &token_addr).unwrap();
    assert_eq!(pending.new_min_profit_stroops, 1_500_000);
    assert_eq!(pending.execute_after, execute_after);

    // Applying 1 second before timelock expires fails
    env.ledger().set_timestamp(execute_after - 1);
    assert_eq!(
        vault.try_apply_hurdle_update(&owner, &agent, &token_addr),
        Err(Ok(Error::HurdleTimelockActive))
    );

    // Applying at exact execute_after timestamp succeeds
    env.ledger().set_timestamp(execute_after);
    let applied = vault.apply_hurdle_update(&owner, &agent, &token_addr);
    assert_eq!(applied, 1_500_000);
    assert_eq!(
        vault.get_vault(&owner, &agent, &token_addr).unwrap().min_profit_stroops,
        1_500_000
    );
    assert!(vault.get_pending_hurdle(&owner, &agent, &token_addr).is_none());

    // Re-applying with no pending update fails
    assert_eq!(
        vault.try_apply_hurdle_update(&owner, &agent, &token_addr),
        Err(Ok(Error::HurdleUpdateNotPending))
    );
}
