-- Knowledge that persuader tools search, divided into topics. Everything is here; the vector database of a
-- server is only a copy of `embeddings` that it builds itself. Ranking happens in the program, because every
-- kind of database would do it differently.

CREATE TABLE topics (
    id          {uuid} PRIMARY KEY,
    -- How clients address the topic. It stays when the name changes.
    topic_key   {key} NOT NULL UNIQUE,
    name        {key} NOT NULL UNIQUE,
    description {text},
    -- Of the documents, for the endings of their words.
    language    {key} NOT NULL CHECK (language IN ('german', 'english', 'other')),
    -- Whether all active users may read it, or only `topic_members` and the teams of its projects.
    everyone    {bool} NOT NULL,
    version     {long} DEFAULT 1 NOT NULL,
    created_at  {time} DEFAULT {now} NOT NULL,
    updated_at  {time} DEFAULT {now} NOT NULL
);

CREATE TABLE topic_members (
    topic_id {uuid} NOT NULL REFERENCES topics (id) ON DELETE CASCADE,
    user_id  {uuid} NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    -- May add and delete documents.
    can_edit {bool} NOT NULL,
    PRIMARY KEY (topic_id, user_id)
);
CREATE INDEX topic_members_user ON topic_members (user_id);

-- What the teams of a project may read.
CREATE TABLE project_topics (
    project_id {uuid} NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    topic_id   {uuid} NOT NULL REFERENCES topics (id) ON DELETE CASCADE,
    PRIMARY KEY (project_id, topic_id)
);
CREATE INDEX project_topics_topic ON project_topics (topic_id);

-- A document never changes: a new file with the same name replaces it under a new id.
CREATE TABLE documents (
    id         {uuid} PRIMARY KEY,
    topic_id   {uuid} NOT NULL REFERENCES topics (id) ON DELETE CASCADE,
    name       {key} NOT NULL,
    content    {bytes} NOT NULL,
    bytes      {long} NOT NULL,
    -- How many passages and words it has.
    passages   {long} NOT NULL,
    words      {long} NOT NULL,
    created_at {time} DEFAULT {now} NOT NULL,
    UNIQUE (topic_id, name)
);

CREATE TABLE passages (
    document_id {uuid} NOT NULL REFERENCES documents (id) ON DELETE CASCADE,
    -- Counts the passages of the document from 0.
    position    {long} NOT NULL,
    title       {text},
    -- 1-based first line, 0 when the document has no lines.
    first_line  {long} NOT NULL,
    content     {text},
    PRIMARY KEY (document_id, position)
);

-- Where the words of a document are, for the search by keywords.
CREATE TABLE document_words (
    -- A hash, so that no rules of a database for comparing texts matter.
    word        {long} NOT NULL,
    document_id {uuid} NOT NULL REFERENCES documents (id) ON DELETE CASCADE,
    -- For each passage that has the word three little-endian i32: position of the passage, how often it has the
    -- word, how many words it has.
    places      {bytes} NOT NULL,
    PRIMARY KEY (word, document_id)
);
CREATE INDEX document_words_document ON document_words (document_id);

-- The vectors of a document, computed once by one of the servers.
CREATE TABLE embeddings (
    document_id   {uuid} NOT NULL REFERENCES documents (id) ON DELETE CASCADE,
    model         {key} NOT NULL,
    -- Little-endian f32, passage after passage. NULL until they are computed.
    vectors       {bytes},
    -- Until then no other server tries.
    claimed_until {time} NOT NULL,
    failed        {bool} NOT NULL,
    PRIMARY KEY (document_id, model)
);
