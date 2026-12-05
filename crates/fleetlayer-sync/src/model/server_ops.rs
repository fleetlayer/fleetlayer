use std::collections::HashSet;
use uuid::Uuid;

use super::errors::{DiffError, LbErrKind, LbResult};
use super::server_meta::{IntoServerMeta, ServerMeta};
use super::signed_meta::SignedMeta;
use crate::model::file_like::FileLike;
use crate::model::file_metadata::FileDiff;
use crate::model::lazy::{LazyStaged1, LazyTree};
use crate::model::server_tree::ServerTree;
use crate::model::tree_like::TreeLike;

type LazyServerStaged1<'a> = LazyStaged1<ServerTree<'a>, Vec<ServerMeta>>;

impl<'a> LazyTree<ServerTree<'a>> {
    pub fn stage_diff_v2(
        self, changes: Vec<FileDiff<SignedMeta>>, version: u64,
    ) -> LbResult<LazyServerStaged1<'a>> {
        self.stage_diff_v3(changes, &HashSet::new(), version)
    }

    /// Fleetlayer: [Self::stage_diff_v2], where the new documents in `with_content` arrive with their content, so
    /// their metadata carries an hmac and a size.
    pub fn stage_diff_v3(
        self, changes: Vec<FileDiff<SignedMeta>>, with_content: &HashSet<Uuid>, version: u64,
    ) -> LbResult<LazyServerStaged1<'a>> {
        // Check new.id == old.id
        for change in &changes {
            if let Some(old) = &change.old {
                if old.id() != change.new.id() {
                    Err(LbErrKind::Diff(DiffError::DiffMalformed))?;
                }
            }
        }

        // Check for changes to digest
        for change in &changes {
            match &change.old {
                Some(old) => {
                    if old.timestamped_value.value.document_hmac()
                        != change.new.timestamped_value.value.document_hmac()
                    {
                        Err(LbErrKind::Diff(DiffError::HmacModificationInvalid))?;
                    }

                    if old.timestamped_value.value.doc_size()
                        != change.new.timestamped_value.value.doc_size()
                    {
                        Err(LbErrKind::Diff(DiffError::SizeModificationInvalid))?;
                    }

                    // Fleetlayer: a stamp changes only with the content it describes
                    if old.stamp() != change.new.stamp() {
                        Err(LbErrKind::Diff(DiffError::HmacModificationInvalid))?;
                    }
                }
                None if with_content.contains(change.new.id()) => {
                    if change.new.timestamped_value.value.doc_size().is_none() {
                        Err(LbErrKind::Diff(DiffError::SizeModificationInvalid))?;
                    }
                    if change.new.timestamped_value.value.document_hmac().is_none() {
                        Err(LbErrKind::Diff(DiffError::HmacModificationInvalid))?;
                    }
                }
                None => {
                    if change.new.timestamped_value.value.doc_size().is_some() {
                        Err(LbErrKind::Diff(DiffError::SizeModificationInvalid))?;
                    }
                    if change.new.timestamped_value.value.document_hmac().is_some() {
                        Err(LbErrKind::Diff(DiffError::HmacModificationInvalid))?;
                    }
                }
            }
        }

        // Check for race conditions and populate prior size
        for change in &changes {
            match &change.old {
                Some(old) => {
                    let current = &self
                        .maybe_find(old.id())
                        .ok_or(LbErrKind::Diff(DiffError::OldFileNotFound))?
                        .file;

                    if current != old {
                        Err(LbErrKind::Diff(DiffError::OldVersionIncorrect))?;
                    }
                }
                None => {
                    // if you're claiming this file is new, it must be globally unique
                    if self.tree.files.maybe_find(change.new.id()).is_some() {
                        Err(LbErrKind::Diff(DiffError::OldVersionRequired))?;
                    }
                }
            }
        }

        Ok(self.stage_unvalidated(changes, version))
    }

    pub fn stage_unvalidated(
        self, changes: Vec<FileDiff<SignedMeta>>, version: u64,
    ) -> LazyServerStaged1<'a> {
        let changes = changes
            .into_iter()
            .map(|change| change.new.add_time(version))
            .collect();

        self.stage(changes)
    }
}
