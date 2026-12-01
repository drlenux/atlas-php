CREATE EXTENSION IF NOT EXISTS vector;

CREATE TABLE IF NOT EXISTS atlas_doc_files (
    path text PRIMARY KEY,
    content_hash text NOT NULL
);

CREATE TABLE IF NOT EXISTS atlas_doc_chunks (
    id text PRIMARY KEY,
    path text NOT NULL REFERENCES atlas_doc_files(path) ON DELETE CASCADE,
    start_line integer NOT NULL,
    content text NOT NULL,
    embedding vector(768) NOT NULL
);

CREATE INDEX IF NOT EXISTS atlas_doc_chunks_path ON atlas_doc_chunks (path);
CREATE INDEX IF NOT EXISTS atlas_doc_chunks_embedding
    ON atlas_doc_chunks USING hnsw (embedding vector_cosine_ops);
