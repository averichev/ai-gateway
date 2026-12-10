use super::{RepositoryError, RequestsRepository};
use crate::security::EncryptedSecret;
use uuid::Uuid;

#[derive(sqlx::FromRow)]
pub(crate) struct OperationRow {
    pub binding: String,
    pub request_hash: String,
    pub state: String,
    pub pending_until_ms: i64,
    pub charged_micro: Option<i64>,
    pub ciphertext: Option<Vec<u8>>,
    pub nonce: Option<Vec<u8>>,
}
impl RequestsRepository {
    pub(crate) async fn claim(
        &self,
        client: Uuid,
        id: Uuid,
        binding: &str,
        request_hash: &str,
        pending_until_ms: i64,
    ) -> Result<bool, RepositoryError> {
        Ok(with_pool!(&self.pool, |pool| {
            sqlx::query("INSERT INTO generation_operations(client_id,operation_id,binding,request_hash,pending_until_ms) VALUES($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING")
                .bind(client).bind(id).bind(binding).bind(request_hash).bind(pending_until_ms).execute(pool).await?.rows_affected()==1
        }))
    }
    pub(crate) async fn operation(
        &self,
        client: Uuid,
        id: Uuid,
    ) -> Result<Option<OperationRow>, RepositoryError> {
        Ok(with_pool!(&self.pool, |pool| {
            sqlx::query_as("SELECT binding,request_hash,pending_until_ms,state,charged_micro,ciphertext,nonce FROM generation_operations WHERE client_id=$1 AND operation_id=$2").bind(client).bind(id).fetch_optional(pool).await?
        }))
    }
    pub(crate) async fn finish_operation(
        &self,
        client: Uuid,
        id: Uuid,
        state: &str,
        cost: Option<i64>,
        result: Option<EncryptedSecret>,
    ) -> Result<(), RepositoryError> {
        with_pool!(&self.pool, |pool| {
            sqlx::query("UPDATE generation_operations SET state=$3,charged_micro=$4,ciphertext=$5,nonce=$6 WHERE client_id=$1 AND operation_id=$2 AND state='pending'")
                .bind(client).bind(id).bind(state).bind(cost).bind(result.as_ref().map(|r|&r.ciphertext)).bind(result.as_ref().map(|r|&r.nonce)).execute(pool).await?;
        });
        Ok(())
    }
}
