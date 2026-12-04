create table if not exists kafka_result_marks (
    launch_id uuid not null,
    topic text not null,
    partition integer not null,
    next_offset bigint not null,
    produced_at timestamptz not null default now(),
    primary key (launch_id, topic, partition)
);
create index if not exists kafka_result_marks_produced on kafka_result_marks (produced_at);
