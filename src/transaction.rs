//! Transactions and the contract-call payloads they carry.
//!
//! Payloads are opaque to consensus: the simulator never executes them. They exist so that
//! blocks have realistic, variably sized contents to hash, gossip and deduplicate.

use rand::distributions::Standard;
use rand::Rng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;

/// Hex-encoded SHA-256 digest.
pub type Hash = String;

/// A 32-byte account address.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Address(Vec<u8>);

impl Address {
    /// Generates a uniformly random address.
    pub fn random<R: Rng + ?Sized>(rng: &mut R) -> Self {
        Self(rng.sample_iter(Standard).take(32).collect())
    }
}

impl fmt::Debug for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "0x{}", hex::encode(&self.0))
    }
}

/// An address acting as a transaction signer.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Signer(pub Address);

/// An opaque 32-byte signature. Signatures are not checked by the simulator.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Signature(Vec<u8>);

impl Signature {
    /// Generates a uniformly random signature.
    pub fn random<R: Rng + ?Sized>(rng: &mut R) -> Self {
        Self(rng.sample_iter(Standard).take(32).collect())
    }
}

impl fmt::Debug for Signature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "0x{}", hex::encode(&self.0))
    }
}

/// The name of the function a payload invokes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Label(Vec<u8>);

impl Label {
    /// Generates a random label between 1 and 31 bytes long.
    pub fn random<R: Rng + ?Sized>(rng: &mut R) -> Self {
        let len = rng.gen_range(1..32);
        Self(rng.sample_iter(Standard).take(len).collect())
    }
}

/// A call argument value.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Argument {
    U8(u8),
    U16(u16),
    U32(u32),
    U64(u64),
    U128(u128),
    Address(Address),
    Signer(Signer),
    Vector(Vec<Argument>),
    Struct(Vec<Argument>),
}

impl Argument {
    /// Generates a random argument whose nesting is at most `depth` levels deep.
    ///
    /// At `depth == 0` only scalar variants are produced, so generation always terminates
    /// and never recurses past the requested depth.
    pub fn random<R: Rng + ?Sized>(rng: &mut R, depth: u32) -> Self {
        let variants = if depth > 0 { 9 } else { 7 };
        match rng.gen_range(0..variants) {
            0 => Self::U8(rng.gen()),
            1 => Self::U16(rng.gen()),
            2 => Self::U32(rng.gen()),
            3 => Self::U64(rng.gen()),
            4 => Self::U128(rng.gen()),
            5 => Self::Address(Address::random(rng)),
            6 => Self::Signer(Signer(Address::random(rng))),
            7 => Self::Vector(Self::random_list(rng, depth - 1)),
            8 => Self::Struct(Self::random_list(rng, depth - 1)),
            _ => unreachable!("variant index is bounded by gen_range"),
        }
    }

    fn random_list<R: Rng + ?Sized>(rng: &mut R, depth: u32) -> Vec<Self> {
        let len = rng.gen_range(1..8);
        (0..len).map(|_| Self::random(rng, depth)).collect()
    }
}

/// A call type argument.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum TypeArgument {
    U8,
    U16,
    U32,
    U64,
    U128,
    Address,
    Signer,
    Vector(Box<TypeArgument>),
    Struct(Vec<TypeArgument>),
}

impl TypeArgument {
    /// Generates a random type whose nesting is at most `depth` levels deep.
    pub fn random<R: Rng + ?Sized>(rng: &mut R, depth: u32) -> Self {
        let variants = if depth > 0 { 9 } else { 7 };
        match rng.gen_range(0..variants) {
            0 => Self::U8,
            1 => Self::U16,
            2 => Self::U32,
            3 => Self::U64,
            4 => Self::U128,
            5 => Self::Address,
            6 => Self::Signer,
            7 => Self::Vector(Box::new(Self::random(rng, depth - 1))),
            8 => {
                let len = rng.gen_range(1..8);
                Self::Struct((0..len).map(|_| Self::random(rng, depth - 1)).collect())
            }
            _ => unreachable!("variant index is bounded by gen_range"),
        }
    }
}

/// A call to `label` on the module at `address`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ExecutionPayload {
    pub address: Address,
    pub label: Label,
    pub arguments: Vec<Argument>,
    pub type_arguments: Vec<TypeArgument>,
}

/// The work a transaction asks the chain to perform.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum TransactionPayload {
    Execution(ExecutionPayload),
}

/// Maximum nesting depth used when generating random payloads.
pub const RANDOM_PAYLOAD_DEPTH: u32 = 8;

/// A user transaction.
///
/// Transactions order by timestamp first, so ordered collections of them (such as the
/// transaction set inside a [`Block`](crate::block::Block)) are oldest-first.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Transaction {
    /// Unix time, in seconds, at which the transaction was created.
    pub timestamp: u64,
    pub nonce: u64,
    pub payload: TransactionPayload,
    pub signers: Vec<Vec<Address>>,
    pub signatures: Vec<Vec<Signature>>,
}

impl Transaction {
    /// Creates a transaction with a random payload stamped with `timestamp`.
    pub fn random_at<R: Rng + ?Sized>(rng: &mut R, timestamp: u64) -> Self {
        Self {
            timestamp,
            nonce: rng.gen(),
            payload: TransactionPayload::Execution(ExecutionPayload {
                address: Address::random(rng),
                label: Label::random(rng),
                arguments: vec![Argument::random(rng, RANDOM_PAYLOAD_DEPTH)],
                type_arguments: vec![TypeArgument::random(rng, RANDOM_PAYLOAD_DEPTH)],
            }),
            signers: vec![vec![Address::random(rng)]],
            signatures: vec![vec![Signature::random(rng)]],
        }
    }

    /// Creates a transaction with a random payload stamped with the current time.
    pub fn random_now<R: Rng + ?Sized>(rng: &mut R) -> Self {
        Self::random_at(rng, crate::unix_now())
    }

    /// Creates a transaction with a random payload and a random timestamp.
    pub fn random<R: Rng + ?Sized>(rng: &mut R) -> Self {
        let timestamp = rng.gen();
        Self::random_at(rng, timestamp)
    }

    /// Content hash over the canonical JSON encoding of the transaction.
    pub fn hash(&self) -> Hash {
        let encoded = serde_json::to_vec(self).expect("transactions always serialize");
        hex::encode(Sha256::digest(encoded))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn depth(arg: &Argument) -> u32 {
        match arg {
            Argument::Vector(items) | Argument::Struct(items) => {
                1 + items.iter().map(depth).max().unwrap_or(0)
            }
            _ => 0,
        }
    }

    #[test]
    fn random_arguments_respect_depth_limit() {
        let mut rng = rand::thread_rng();
        for max_depth in 0..6 {
            for _ in 0..500 {
                assert!(depth(&Argument::random(&mut rng, max_depth)) <= max_depth);
            }
        }
    }

    #[test]
    fn zero_depth_arguments_are_scalars() {
        let mut rng = rand::thread_rng();
        for _ in 0..1_000 {
            let arg = Argument::random(&mut rng, 0);
            assert!(!matches!(arg, Argument::Vector(_) | Argument::Struct(_)));
            let ty = TypeArgument::random(&mut rng, 0);
            assert!(!matches!(
                ty,
                TypeArgument::Vector(_) | TypeArgument::Struct(_)
            ));
        }
    }

    #[test]
    fn distinct_transactions_hash_differently() {
        let mut rng = rand::thread_rng();
        let a = Transaction::random_now(&mut rng);
        let b = Transaction::random_now(&mut rng);
        assert_ne!(a, b);
        assert_ne!(a.hash(), b.hash());
        assert_eq!(a.hash(), a.clone().hash());
    }
}
