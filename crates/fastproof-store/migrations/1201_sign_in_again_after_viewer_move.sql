-- The trace viewer left the application's address in 0.2.4. Browsers drop the part of the old
-- one they still hold when a person signs in, so everybody signs in once after the upgrade.
do $$
begin
  if to_regclass('platform_sessions') is not null then
    delete from platform_sessions;
  end if;
end
$$;
