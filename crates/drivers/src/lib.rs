//! Drivers de Ferro. Cada motor implementa `ferro_core::Connection`.

use std::sync::Arc;

use ferro_core::{ConnectionConfig, DbError, DbResult, DriverKind};

#[cfg(feature = "mongo")]
pub mod mongo;
#[cfg(feature = "mssql")]
pub mod mssql;
#[cfg(feature = "mysql")]
pub mod mysql;
#[cfg(feature = "postgres")]
pub mod postgres;
#[cfg(feature = "redis")]
pub mod redis;
#[cfg(feature = "sqlite")]
pub mod sqlite;

pub(crate) mod util;

/// Abre una conexión con el driver correspondiente al motor configurado.
pub async fn connect(cfg: &ConnectionConfig) -> DbResult<Arc<dyn ferro_core::Connection>> {
    match cfg.kind {
        DriverKind::Postgres => {
            #[cfg(feature = "postgres")]
            {
                Ok(postgres::connect(cfg).await?)
            }
            #[cfg(not(feature = "postgres"))]
            {
                unsupported(cfg.kind)
            }
        }
        DriverKind::MySql => {
            #[cfg(feature = "mysql")]
            {
                Ok(mysql::connect(cfg).await?)
            }
            #[cfg(not(feature = "mysql"))]
            {
                unsupported(cfg.kind)
            }
        }
        DriverKind::Sqlite => {
            #[cfg(feature = "sqlite")]
            {
                Ok(sqlite::connect(cfg).await?)
            }
            #[cfg(not(feature = "sqlite"))]
            {
                unsupported(cfg.kind)
            }
        }
        DriverKind::SqlServer => {
            #[cfg(feature = "mssql")]
            {
                Ok(mssql::connect(cfg).await?)
            }
            #[cfg(not(feature = "mssql"))]
            {
                unsupported(cfg.kind)
            }
        }
        DriverKind::Mongo => {
            #[cfg(feature = "mongo")]
            {
                Ok(mongo::connect(cfg).await?)
            }
            #[cfg(not(feature = "mongo"))]
            {
                unsupported(cfg.kind)
            }
        }
        DriverKind::Redis => {
            #[cfg(feature = "redis")]
            {
                Ok(redis::connect(cfg).await?)
            }
            #[cfg(not(feature = "redis"))]
            {
                unsupported(cfg.kind)
            }
        }
    }
}

#[allow(dead_code)]
fn unsupported(kind: DriverKind) -> DbResult<Arc<dyn ferro_core::Connection>> {
    Err(DbError::new(format!(
        "El driver de {} no se compiló en este binario",
        kind.label()
    )))
}

/// Instala el proveedor criptográfico de rustls. Debe llamarse una vez al
/// arrancar la app para que no haya ambigüedad entre ring y aws-lc-rs.
pub fn install_crypto_provider() {
    #[cfg(feature = "postgres")]
    {
        #[allow(deprecated)]
        {
            let _ = rustls::crypto::ring::default_provider().install_default();
        }
    }
}
