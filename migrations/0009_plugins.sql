-- Plugins of the server: WebAssembly components that check what users want to save.

CREATE TABLE plugins (
    id          {uuid} PRIMARY KEY,
    -- As it calls itself.
    name        {key} NOT NULL UNIQUE,
    -- Version, summary and events, as it describes itself.
    about       {json} NOT NULL,
    -- SHA-256 of the component as hexadecimal digits.
    fingerprint {key} NOT NULL,
    -- The component, compressed with gzip.
    component   {bytes} NOT NULL,
    -- Of the component before it is compressed.
    bytes       {long} NOT NULL,
    -- An object that administrators write and the plugin reads.
    settings    {json} NOT NULL,
    active      {bool} NOT NULL,
    version     {long} DEFAULT 1 NOT NULL,
    updated_at  {time} DEFAULT {now} NOT NULL
);
