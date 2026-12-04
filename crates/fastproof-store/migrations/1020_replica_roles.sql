alter table replica_levels add column if not exists roles text[] not null default '{}';
