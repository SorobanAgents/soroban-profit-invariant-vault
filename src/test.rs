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

#[test]
fn test_zero_hurdle_break_even_succeeds_and_loss_reverts() {
    let env = Env::default();
    let (vault, strat_id, token_addr, owner, agent) = setup_vault(&env);
    let token_client = token::Client::new(&env, &token_addr);

    // Zero hurdle: min_profit_stroops == 0 allows break-even (net_delta == 0)
    vault.deposit_vault(&owner, &agent, &token_addr, &100_000_000, &0);

    // Break-even trade: borrows 50_000_000, returns exact 50_000_000 (net_delta == 0)
    let mut even_args: Vec<Val> = Vec::new(&env);
    even_args.push_back(token_addr.into_val(&env));
    even_args.push_back(vault.address.into_val(&env));
    even_args.push_back(50_000_000i128.into_val(&env));

    let net_profit = vault.execute_guarded(
        &owner,
        &agent,
        &token_addr,
        &strat_id,
        &symbol_short!("run_trade"),
        &even_args,
        &50_000_000,
    );
    assert_eq!(net_profit, 0);
    assert_eq!(token_client.balance(&vault.address), 100_000_000);
    let state = vault.get_vault(&owner, &agent, &token_addr).unwrap();
    assert_eq!(state.allocated_stroops, 100_000_000);
    assert_eq!(state.cumulative_profit_stroops, 0);
    assert_eq!(state.total_profitable_runs, 1);

    // 1-stroop loss under zero hurdle MUST revert with Error(Contract, #5)
    let mut loss_args: Vec<Val> = Vec::new(&env);
    loss_args.push_back(token_addr.into_val(&env));
    loss_args.push_back(vault.address.into_val(&env));
    loss_args.push_back(49_999_999i128.into_val(&env));

    let res = vault.try_execute_guarded(
        &owner,
        &agent,
        &token_addr,
        &strat_id,
        &symbol_short!("run_trade"),
        &loss_args,
        &50_000_000,
    );
    assert_eq!(res, Err(Ok(Error::ProfitInvariantViolated)));
    assert_eq!(token_client.balance(&vault.address), 100_000_000);

    // Negative min_profit_stroops is rejected with InvalidMinProfit (#8)
    let neg_res = vault.try_deposit_vault(&owner, &agent, &token_addr, &10_000_000, &-1);
    assert_eq!(neg_res, Err(Ok(Error::InvalidMinProfit)));
}

#[test]
fn test_exact_min_profit_equality_boundary() {
    let env = Env::default();
    let (vault, strat_id, token_addr, owner, agent) = setup_vault(&env);
    let token_client = token::Client::new(&env, &token_addr);

    let hurdle: i128 = 500_000;
    vault.deposit_vault(&owner, &agent, &token_addr, &100_000_000, &hurdle);

    // 1 stroop below exact hurdle MUST fail with ProfitInvariantViolated (#5)
    let mut below_args: Vec<Val> = Vec::new(&env);
    below_args.push_back(token_addr.into_val(&env));
    below_args.push_back(vault.address.into_val(&env));
    below_args.push_back((50_000_000 + hurdle - 1).into_val(&env));

    let below_res = vault.try_execute_guarded(
        &owner,
        &agent,
        &token_addr,
        &strat_id,
        &symbol_short!("run_trade"),
        &below_args,
        &50_000_000,
    );
    assert_eq!(below_res, Err(Ok(Error::ProfitInvariantViolated)));
    assert_eq!(token_client.balance(&vault.address), 100_000_000);

    // Exact equality (net_delta == min_profit_stroops) MUST succeed
    let mut exact_args: Vec<Val> = Vec::new(&env);
    exact_args.push_back(token_addr.into_val(&env));
    exact_args.push_back(vault.address.into_val(&env));
    exact_args.push_back((50_000_000 + hurdle).into_val(&env));

    let profit = vault.execute_guarded(
        &owner,
        &agent,
        &token_addr,
        &strat_id,
        &symbol_short!("run_trade"),
        &exact_args,
        &50_000_000,
    );
    assert_eq!(profit, hurdle);
    assert_eq!(token_client.balance(&vault.address), 100_500_000);
    let state = vault.get_vault(&owner, &agent, &token_addr).unwrap();
    assert_eq!(state.allocated_stroops, 100_500_000);
    assert_eq!(state.cumulative_profit_stroops, hurdle);
    assert_eq!(state.total_profitable_runs, 1);
}

#[test]
fn test_multi_agent_vault_isolation_on_shared_contract() {
    let env = Env::default();
    let (vault, strat_id, token_addr, owner_a, agent_a) = setup_vault(&env);
    let token_client = token::Client::new(&env, &token_addr);
    let asset = token::StellarAssetClient::new(&env, &token_addr);

    let owner_b = Address::generate(&env);
    let agent_b = Address::generate(&env);
    asset.mint(&owner_b, &500_000_000);

    // Two independent (owner, agent, token) vaults on the same contract instance
    vault.deposit_vault(&owner_a, &agent_a, &token_addr, &100_000_000, &200_000);
    vault.deposit_vault(&owner_b, &agent_b, &token_addr, &200_000_000, &1_000_000);
    assert_eq!(token_client.balance(&vault.address), 300_000_000);

    // Agent A cannot advance more than its own allocated_stroops even though contract holds 300M
    let mut over_args: Vec<Val> = Vec::new(&env);
    over_args.push_back(token_addr.into_val(&env));
    over_args.push_back(vault.address.into_val(&env));
    over_args.push_back(151_000_000i128.into_val(&env));
    let over_res = vault.try_execute_guarded(
        &owner_a,
        &agent_a,
        &token_addr,
        &strat_id,
        &symbol_short!("run_trade"),
        &over_args,
        &150_000_000,
    );
    assert_eq!(over_res, Err(Ok(Error::InsufficientVaultBalance)));

    // Agent A executes a profitable trade (+1_000_000); Agent B's vault remains untouched
    let mut a_args: Vec<Val> = Vec::new(&env);
    a_args.push_back(token_addr.into_val(&env));
    a_args.push_back(vault.address.into_val(&env));
    a_args.push_back(51_000_000i128.into_val(&env));
    let profit_a = vault.execute_guarded(
        &owner_a,
        &agent_a,
        &token_addr,
        &strat_id,
        &symbol_short!("run_trade"),
        &a_args,
        &50_000_000,
    );
    assert_eq!(profit_a, 1_000_000);

    // Freeze Agent A's vault; Agent B can still execute profitably
    vault.set_frozen(&owner_a, &agent_a, &token_addr, &true);
    let frozen_a = vault.try_execute_guarded(
        &owner_a,
        &agent_a,
        &token_addr,
        &strat_id,
        &symbol_short!("run_trade"),
        &a_args,
        &50_000_000,
    );
    assert_eq!(frozen_a, Err(Ok(Error::VaultFrozen)));

    let mut b_args: Vec<Val> = Vec::new(&env);
    b_args.push_back(token_addr.into_val(&env));
    b_args.push_back(vault.address.into_val(&env));
    b_args.push_back(103_000_000i128.into_val(&env));
    let profit_b = vault.execute_guarded(
        &owner_b,
        &agent_b,
        &token_addr,
        &strat_id,
        &symbol_short!("run_trade"),
        &b_args,
        &100_000_000,
    );
    assert_eq!(profit_b, 3_000_000);

    // Verify complete state isolation
    let state_a = vault.get_vault(&owner_a, &agent_a, &token_addr).unwrap();
    let state_b = vault.get_vault(&owner_b, &agent_b, &token_addr).unwrap();
    assert_eq!(state_a.allocated_stroops, 101_000_000);
    assert_eq!(state_a.cumulative_profit_stroops, 1_000_000);
    assert_eq!(state_a.total_profitable_runs, 1);
    assert!(state_a.frozen);

    assert_eq!(state_b.allocated_stroops, 203_000_000);
    assert_eq!(state_b.cumulative_profit_stroops, 3_000_000);
    assert_eq!(state_b.total_profitable_runs, 1);
    assert!(!state_b.frozen);

    // Owner A withdrawing cannot draw into Owner B's allocation
    assert_eq!(
        vault.try_withdraw_vault(&owner_a, &agent_a, &token_addr, &101_000_001),
        Err(Ok(Error::InsufficientVaultBalance))
    );
    vault.withdraw_vault(&owner_a, &agent_a, &token_addr, &101_000_000);
    assert_eq!(token_client.balance(&vault.address), 203_000_000);
}
