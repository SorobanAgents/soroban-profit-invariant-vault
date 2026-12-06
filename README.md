# soroban-profit-invariant-vault

**Atomic Post-Condition Profit-Invariant Vault for Autonomous AI Agents on Stellar Soroban (Protocol 30)**

Traditional agent policy engines (`approve`, spending limits, whitelists) only restrict *where* or *how much* an agent can spend — they do not enforce **economic outcome** on-chain. `soroban-profit-invariant-vault` wraps external Soroban strategy/DeFi invocations inside a strict post-condition invariant:

- **Unbreakable Balance Post-Condition (`execute_guarded`):** Records `before_bal`, invokes an arbitrary external target contract (`env.invoke_contract`), measures `after_bal`, and verifies `after_bal - before_bal >= min_profit_stroops`.
- **Atomic Ledger Rollback on Loss:** Any strategy loss, slippage, or exploit shortfall returns `Error(Contract, #5)` (`ProfitInvariantViolated`), causing Soroban to atomically revert the entire transaction with **0 principal lost**.
- **Reentrancy Lock & Owner Controls:** Enforces `executing` mutex across cross-contract calls plus owner-only `withdraw_vault` and emergency `set_frozen`.

## Live Stellar Testnet Verification

| Item | Proof / Link |
| :--- | :--- |
| **Testnet Contract ID** | [`CCZMKHD2XWAZY7HWLO4F4RV53LXH3XLX6PNFNVPJPYPIXQGDUDSXGUOX`](https://stellar.expert/explorer/testnet/contract/CCZMKHD2XWAZY7HWLO4F4RV53LXH3XLX6PNFNVPJPYPIXQGDUDSXGUOX) |
| **Settlement Token (Native XLM SAC)** | `CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC` |
| **Deposit Vault (5 XLM) Tx** | [`be870cd2...`](https://stellar.expert/explorer/testnet/tx/be870cd28d7e22f005f115cabbfeb351e7ec8952d3c7e96b3c3a894acaca1325) |
| **Atomic Loss Rollback Enforcement** | Verified live simulation revert: `HostError: Error(Contract, #5)` (`ProfitInvariantViolated`) |
| **Withdraw Vault (2.5 XLM) Tx** | [`c77a58f5...`](https://stellar.expert/explorer/testnet/tx/c77a58f5870544268c0e771181793f1b5c4ac2d06df239bb4f835ac907f9a91b) |

## Quickstart & Tests

```bash
cargo test
cargo build --target wasm32v1-none --release
```

3/3 Soroban Rust invariant, atomic-rollback, and freeze/withdraw tests passing (`soroban-sdk v27.0.2`).

## Community & Support

- **Discord (`Sparky SorobanAgents`):** [https://discord.gg/NJKWyQ97AV](https://discord.gg/NJKWyQ97AV) (`#profit-vault`, `#wave-issues`, `#dev-help`)

## License

MIT — SparkyPunk (`SorobanAgents`)
