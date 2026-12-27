-- Knowledge that persuader tools search, divided into topics. Everything is here; the vector database of a
-- server is only a copy of `embeddings` that it builds itself. Ranking happens in the program, so this needs
-- nothing that only PostgreSQL has.

CREATE TABLE topics (
    id          uuid PRIMARY KEY,
    -- How clients address the topic. It stays when the name changes.
    topic_key   varchar(80) NOT NULL UNIQUE,
    name        varchar(80) NOT NULL UNIQUE,
    description varchar(500) NOT NULL,
    -- Of the documents, for the endings of their words.
    language    text NOT NULL CHECK (language IN ('german', 'english', 'other')),
    -- Whether all active users may read it, or only `topic_members` and the teams of its projects.
    everyone    boolean NOT NULL,
    version     bigint NOT NULL DEFAULT 1,
    created_at  timestamptz NOT NULL DEFAULT now(),
    updated_at  timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE topic_members (
    topic_id uuid NOT NULL REFERENCES topics ON DELETE CASCADE,
    user_id  uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    -- May add and delete documents.
    can_edit boolean NOT NULL,
    PRIMARY KEY (topic_id, user_id)
);
CREATE INDEX topic_members_user ON topic_members (user_id);

-- What the teams of a project may read.
CREATE TABLE project_topics (
    project_id uuid NOT NULL REFERENCES projects ON DELETE CASCADE,
    topic_id   uuid NOT NULL REFERENCES topics ON DELETE CASCADE,
    PRIMARY KEY (project_id, topic_id)
);
CREATE INDEX project_topics_topic ON project_topics (topic_id);

-- A document never changes: a new file with the same name replaces it under a new id.
CREATE TABLE documents (
    id         uuid PRIMARY KEY,
    topic_id   uuid NOT NULL REFERENCES topics ON DELETE CASCADE,
    name       varchar(255) NOT NULL,
    content    bytea NOT NULL,
    bytes      bigint NOT NULL,
    -- How many passages and words it has.
    passages   bigint NOT NULL,
    words      bigint NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (topic_id, name)
);

CREATE TABLE passages (
    document_id uuid NOT NULL REFERENCES documents ON DELETE CASCADE,
    -- Counts the passages of the document from 0.
    position    integer NOT NULL,
    title       text NOT NULL,
    -- 1-based first line, 0 when the document has no lines.
    first_line  integer NOT NULL,
    content     text NOT NULL,
    PRIMARY KEY (document_id, position)
);

-- Where the words of a document are, for the search by keywords.
CREATE TABLE document_words (
    -- A hash, so that no rules of a database for comparing texts matter.
    word        bigint NOT NULL,
    document_id uuid NOT NULL REFERENCES documents ON DELETE CASCADE,
    -- For each passage that has the word three little-endian i32: position of the passage, how often it has the
    -- word, how many words it has.
    places      bytea NOT NULL,
    PRIMARY KEY (word, document_id)
);
CREATE INDEX document_words_document ON document_words (document_id);

-- The vectors of a document, computed once by one of the servers.
CREATE TABLE embeddings (
    document_id   uuid NOT NULL REFERENCES documents ON DELETE CASCADE,
    model         varchar(255) NOT NULL,
    -- Little-endian f32, passage after passage. NULL until they are computed.
    vectors       bytea,
    -- Until then no other server tries.
    claimed_until timestamptz NOT NULL,
    failed        boolean NOT NULL DEFAULT false,
    PRIMARY KEY (document_id, model)
);
