use bdk_chain::{BlockId, ConfirmationBlockTime};
use bdk_wallet::descriptor::IntoWalletDescriptor;
use bdk_wallet::test_utils::*;
use bdk_wallet::{KeychainKind, Update, Wallet};
use bitcoin::hashes::Hash;
use bitcoin::{Amount, FeeRate, NetworkKind, OutPoint, Psbt, Transaction, TxIn, TxOut};
use miniscript::descriptor::KeyMapWrapper;

fn sign(wallet: &Wallet, mut psbt: Psbt) -> Transaction {
    let keymap = get_test_wpkh_and_change_desc()
        .0
        .into_wallet_descriptor(wallet.secp_ctx(), NetworkKind::Test)
        .unwrap()
        .1;
    psbt.sign(&KeyMapWrapper::from(keymap), wallet.secp_ctx())
        .unwrap();
    assert!(wallet.try_finalize_psbt(&mut psbt).unwrap().is_finalized());
    psbt.extract_tx().unwrap()
}

/// Bumps the fee of a payment, and then both transactions leave the mempool. Returns the wallet's
/// confirmed and pending balance.
fn balance_after_evictions(report_original_first: bool) -> (Amount, Amount) {
    let (desc, change_desc) = get_test_wpkh_and_change_desc();
    let (mut wallet, _) = get_funded_wallet(desc, change_desc);
    let recipient = bitcoin::ScriptBuf::new_p2wsh(&Hash::hash(b"recipient"));
    let mut builder = wallet.build_tx();
    builder.add_recipient(recipient, Amount::from_sat(10_000));
    let psbt = builder.finish().unwrap();
    let original = sign(&wallet, psbt);
    let original_txid = original.compute_txid();
    wallet.apply_unconfirmed_txs([(original, 1000)]);
    let mut builder = wallet.build_fee_bump(original_txid).unwrap();
    builder.fee_rate(FeeRate::from_sat_per_vb(5).unwrap());
    let psbt = builder.finish().unwrap();
    let replacement = sign(&wallet, psbt);
    let replacement_txid = replacement.compute_txid();

    if report_original_first {
        wallet.apply_evicted_txs([(original_txid, 1002)]);
        wallet.apply_unconfirmed_txs([(replacement, 1001)]);
    } else {
        wallet.apply_unconfirmed_txs([(replacement, 1001)]);
        wallet.apply_evicted_txs([(original_txid, 1002)]);
    }
    wallet.apply_evicted_txs([(replacement_txid, 2000)]);
    (wallet.balance().confirmed, wallet.balance().trusted_pending)
}

#[test]
fn eviction_of_replaced_tx_is_recorded() {
    let (confirmed, pending) = balance_after_evictions(true);
    assert_eq!(
        (confirmed, pending),
        (Amount::from_sat(50_000), Amount::ZERO)
    );

    let (confirmed, pending) = balance_after_evictions(false);
    assert_eq!(
        (confirmed, pending),
        (Amount::from_sat(50_000), Amount::ZERO)
    );
}

/// Confirms a payment to the wallet and reorgs its block. Returns whether the wallet still lists
/// the payment.
fn listed_after_reorg(report_eviction: bool) -> bool {
    let (desc, change_desc) = get_test_wpkh_and_change_desc();
    let (mut wallet, _) = get_funded_wallet(desc, change_desc);
    let tip = wallet.latest_checkpoint();
    let height = tip.height() + 1;
    let block_id = BlockId {
        height,
        hash: Hash::hash(b"block"),
    };
    let payment = Transaction {
        input: vec![TxIn {
            previous_output: OutPoint::new(Hash::hash(b"payer"), 0),
            ..Default::default()
        }],
        output: vec![TxOut {
            value: Amount::from_sat(20_000),
            script_pubkey: wallet
                .reveal_next_address(KeychainKind::External)
                .script_pubkey(),
        }],
        ..new_tx(0)
    };
    let txid = payment.compute_txid();
    wallet.apply_unconfirmed_txs([(payment, 100)]);
    insert_checkpoint(&mut wallet, block_id);
    insert_anchor(
        &mut wallet,
        txid,
        ConfirmationBlockTime {
            block_id,
            confirmation_time: 150,
        },
    );
    if report_eviction {
        // It left the mempool because it was confirmed.
        wallet.apply_evicted_txs([(txid, 200)]);
    }
    let reorg = tip
        .push(BlockId {
            height,
            hash: Hash::hash(b"other block"),
        })
        .unwrap();
    wallet
        .apply_update(Update {
            chain: Some(reorg),
            ..Default::default()
        })
        .unwrap();
    wallet.transactions().any(|tx| tx.tx_node.txid == txid)
}

#[test]
fn eviction_of_confirmed_tx_is_ignored() {
    assert!(listed_after_reorg(false));
    assert!(listed_after_reorg(true));
}
