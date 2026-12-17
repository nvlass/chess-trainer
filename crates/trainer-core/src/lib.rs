//! Core of the chess trainer.
//!
//! The design rule: **every chess fact comes from here, never from the LLM.**
//! Move legality and notation come from `cozy-chess`; evaluations and lines come
//! from a UCI engine (Stockfish); static facts (hanging pieces, pins, pawn
//! structure, king safety) come from [`features`]. The LLM layer (to come) only
//! interprets the user's intent and narrates what these tools return.

pub mod analysis;
pub mod board_view;
pub mod claims;
pub mod drift;
pub mod engine;
pub mod features;
pub mod game;
pub mod mistakes;
pub mod notation;
pub mod pgn;
pub mod plan;
pub mod plans;
pub mod profile;
pub mod purpose;
pub mod simplify;

pub use cozy_chess::{Board, Color, Move, Piece, Square};
