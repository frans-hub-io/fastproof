create table if not exists tm_import_records (
    job_id uuid not null references tm_jobs (id) on delete cascade,
    project_id uuid not null references projects (id) on delete cascade,
    kind text not null,
    line bigint not null,
    record_id uuid,
    number bigint,
    primary key (job_id, kind, line),
    constraint tm_import_records_kind_check check (kind in ('shared_step', 'requirement'))
);
create index if not exists tm_import_records_project on tm_import_records (project_id);
create table if not exists tm_exports (
    id uuid primary key,
    project_id uuid not null references projects (id) on delete cascade,
    created_at timestamptz not null default now()
);
create index if not exists tm_exports_project on tm_exports (project_id);
