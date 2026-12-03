CREATE TABLE tenant_openai_budgets (
    tenant_id BLOB NOT NULL PRIMARY KEY REFERENCES tenants(id) ON DELETE CASCADE,
    project_id TEXT NOT NULL,
    revision BLOB NOT NULL,
    ciphertext BLOB NOT NULL,
    nonce BLOB NOT NULL,
    algorithm TEXT NOT NULL,
    key_version INTEGER NOT NULL
);
