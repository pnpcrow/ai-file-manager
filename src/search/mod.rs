//! Search in the open folder (PR 11): file names and the text of txt, md, PDF and
//! docx files, kept in a local index that follows changes to the folder.

pub mod chips;
pub mod engine;
pub mod extract;
pub mod fulltext;
pub mod fuse;
pub mod global;
pub mod index;
pub mod intent;
pub mod kodic;
pub mod models;
pub mod query;
pub mod text;
pub mod tokenize;
pub mod vectors;
pub mod worker;
