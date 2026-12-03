CREATE TABLE tenant_openai_budgets (
    tenant_id UUID PRIMARY KEY REFERENCES tenants(id) ON DELETE CASCADE,
    project_id TEXT NOT NULL,
    revision UUID NOT NULL,
    ciphertext BYTEA NOT NULL,
    nonce BYTEA NOT NULL,
    algorithm TEXT NOT NULL,
    key_version INTEGER NOT NULL
);
