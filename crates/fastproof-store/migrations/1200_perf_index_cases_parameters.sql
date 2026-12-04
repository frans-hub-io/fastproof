-- no-transaction
create index concurrently if not exists cases_parameters on cases (project_id, id) where body ? 'parameters';
