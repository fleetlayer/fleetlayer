use crate::ServerError;
use crate::ServerError::ClientError;
use crate::ServerError::InternalError;
use crate::account_service::DeleteAccountHelperError;
use crate::account_service::GetUsageHelperError;
use db_rs::errors::Error as DbError;
use fleetlayer_sync::model::api::*;
use fleetlayer_sync::model::errors::{DiffError, LbErr, LbErrKind};
use std::fmt::Debug;
use std::io::Error;
use std::sync::PoisonError;

impl<T: Debug> From<Error> for ServerError<T> {
    fn from(err: Error) -> Self {
        internal!("IO Error: {:?}", err)
    }
}

impl<T: Debug> From<Box<bincode::ErrorKind>> for ServerError<T> {
    fn from(err: Box<bincode::ErrorKind>) -> Self {
        internal!("Bincode error: {:?}", err)
    }
}

impl<T: Debug> From<serde_json::Error> for ServerError<T> {
    fn from(err: serde_json::Error) -> Self {
        internal!("Serde json Error: {:?}", err)
    }
}

impl From<LbErr> for ServerError<GetUsageError> {
    fn from(err: LbErr) -> Self {
        internal!("{:?}", err)
    }
}

impl From<ServerError<GetUsageHelperError>> for ServerError<GetUsageError> {
    fn from(e: ServerError<GetUsageHelperError>) -> Self {
        match e {
            ServerError::ClientError(GetUsageHelperError::UserNotFound) => {
                ClientError(GetUsageError::UserNotFound)
            }
            _ => internal!("{:?}", e),
        }
    }
}

impl From<LbErr> for ServerError<DeleteAccountHelperError> {
    fn from(err: LbErr) -> Self {
        internal!("{:?}", err)
    }
}

impl From<ServerError<DeleteAccountHelperError>> for ServerError<DeleteAccountError> {
    fn from(err: ServerError<DeleteAccountHelperError>) -> Self {
        match err {
            ClientError(DeleteAccountHelperError::UserNotFound) => {
                ClientError(DeleteAccountError::UserNotFound)
            }
            InternalError(msg) => InternalError(msg),
        }
    }
}

impl From<ServerError<DeleteAccountHelperError>> for ServerError<DeleteSubAccountError> {
    fn from(err: ServerError<DeleteAccountHelperError>) -> Self {
        match err {
            ClientError(DeleteAccountHelperError::UserNotFound) => {
                ClientError(DeleteSubAccountError::UserNotFound)
            }
            InternalError(msg) => InternalError(msg),
        }
    }
}

impl From<LbErr> for ServerError<UpsertError> {
    fn from(err: LbErr) -> Self {
        use fleetlayer_sync::model::api::UpsertError::*;
        match err.kind {
            LbErrKind::Diff(diff) => match diff {
                DiffError::OldVersionIncorrect => ClientError(OldVersionIncorrect),
                DiffError::OldFileNotFound => ClientError(OldFileNotFound),
                DiffError::OldVersionRequired => ClientError(OldVersionRequired),
                DiffError::DiffMalformed => ClientError(DiffMalformed),
                DiffError::HmacModificationInvalid => ClientError(HmacModificationInvalid),
                DiffError::SizeModificationInvalid => ClientError(SizeModificationInvalid),
            },
            LbErrKind::InsufficientPermission => ClientError(NotPermissioned),
            LbErrKind::Validation(fail) => ClientError(Validation(fail)),
            LbErrKind::RootModificationInvalid => ClientError(RootModificationInvalid),
            LbErrKind::Unexpected(msg) => InternalError(msg),
            _ => internal!("{:?}", err),
        }
    }
}

impl From<LbErr> for ServerError<ChangeDocError> {
    fn from(err: LbErr) -> Self {
        use fleetlayer_sync::model::api::ChangeDocError::*;
        match err.kind {
            LbErrKind::InsufficientPermission => ClientError(NotPermissioned),
            _ => internal!("{:?}", err),
        }
    }
}

impl From<LbErr> for ServerError<GetDocumentError> {
    fn from(err: LbErr) -> Self {
        internal!("{:?}", err)
    }
}

impl From<LbErr> for ServerError<GetDocHistoryError> {
    fn from(err: LbErr) -> Self {
        internal!("{:?}", err)
    }
}

impl From<LbErr> for ServerError<GetFileIdsError> {
    fn from(err: LbErr) -> Self {
        internal!("{:?}", err)
    }
}

impl From<LbErr> for ServerError<GetUpdatesError> {
    fn from(err: LbErr) -> Self {
        internal!("{:?}", err)
    }
}

impl<T: Debug> From<DbError> for ServerError<T> {
    fn from(value: DbError) -> Self {
        internal!("db-rs error {:?}", value)
    }
}

impl<T: Debug, G> From<PoisonError<G>> for ServerError<T> {
    fn from(value: PoisonError<G>) -> Self {
        internal!("mutex poisoned {:?}", value)
    }
}

impl From<LbErr> for ServerError<crate::validation::ValidationError> {
    fn from(err: LbErr) -> Self {
        internal!("{:?}", err)
    }
}
