ALTER TABLE model_routes ADD COLUMN tariff_json text;
CREATE TABLE generation_operations (
    client_id uuid NOT NULL REFERENCES gateway_clients(id) ON DELETE CASCADE,
    operation_id uuid NOT NULL,
    binding text NOT NULL,
    request_hash text NOT NULL,
    pending_until_ms bigint NOT NULL,
    state text NOT NULL DEFAULT 'pending',
    charged_micro bigint CHECK (charged_micro >= 0),
    ciphertext bytea,
    nonce bytea,
    PRIMARY KEY (client_id, operation_id)
);
