//! Search in the open folder (PR 11): file names and the text of txt, md, PDF and
//! docx files, kept in a local index that follows changes to the folder.

pub mod extract;
pub mod tokenize;
pub mod fulltext;
pub mod vectors;
pub mod query;
pub mod fuse;
pub mod models;
pub mod kodic;
pub mod index;
pub mod intent;
pub mod engine;
pub mod text;
