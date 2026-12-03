use sqlx::FromRow;
use uuid::Uuid;

use super::{AuthRepository, RepositoryError};
use crate::{domain::ProviderSecretRecord, security::EncryptedSecret};

#[derive(FromRow)]
pub(crate) struct BudgetBinding {
    pub project_id: String,
    pub revision: Uuid,
    #[sqlx(flatten)]
    pub secret: ProviderSecretRecord,
}

impl AuthRepository {
    pub(crate) async fn budget_binding(
        &self,
        tenant: Uuid,
    ) -> Result<Option<BudgetBinding>, RepositoryError> {
        Ok(with_pool!(&self.pool, |pool| {
            sqlx::query_as(
                "SELECT project_id, revision, ciphertext, nonce, algorithm, key_version
                 FROM tenant_openai_budgets WHERE tenant_id = $1",
            )
            .bind(tenant)
            .fetch_optional(pool)
            .await
        })?)
    }

    pub(crate) async fn save_budget_binding(
        &self,
        tenant: Uuid,
        project: &str,
        secret: Option<EncryptedSecret>,
    ) -> Result<(), RepositoryError> {
        let revision = Uuid::new_v4();
        if let Some(secret) = secret {
            with_pool!(&self.pool, |pool| {
                sqlx::query(
                    "INSERT INTO tenant_openai_budgets
                        (tenant_id, project_id, revision, ciphertext, nonce, algorithm, key_version)
                     VALUES ($1, $2, $3, $4, $5, $6, $7)
                     ON CONFLICT (tenant_id) DO UPDATE SET
                        project_id = excluded.project_id, revision = excluded.revision,
                        ciphertext = excluded.ciphertext, nonce = excluded.nonce,
                        algorithm = excluded.algorithm, key_version = excluded.key_version",
                )
                .bind(tenant)
                .bind(project)
                .bind(revision)
                .bind(secret.ciphertext)
                .bind(secret.nonce)
                .bind(secret.algorithm)
                .bind(secret.key_version)
                .execute(pool)
                .await?;
            });
        } else {
            let updated = with_pool!(&self.pool, |pool| {
                sqlx::query(
                    "UPDATE tenant_openai_budgets SET project_id = $2, revision = $3 WHERE tenant_id = $1",
                )
                .bind(tenant)
                .bind(project)
                .bind(revision)
                .execute(pool)
                .await?
                .rows_affected()
            });
            if updated == 0 {
                return Err(RepositoryError::NotFound);
            }
        }
        Ok(())
    }

    pub(crate) async fn remove_budget_binding(&self, tenant: Uuid) -> Result<(), RepositoryError> {
        with_pool!(&self.pool, |pool| {
            sqlx::query("DELETE FROM tenant_openai_budgets WHERE tenant_id = $1")
                .bind(tenant)
                .execute(pool)
                .await?;
        });
        Ok(())
    }
}
