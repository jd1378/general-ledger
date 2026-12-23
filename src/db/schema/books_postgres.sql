-- The first schema on the search path with accounting tables, also one this role may not use, which PostgreSQL passes over
with path as (
  select n, trim(entry) as entry from unnest(string_to_array(current_setting('search_path'), ',')) with ordinality as p(entry, n)
), named as (
  select n, case
    when entry = '"$user"' then current_user::text
    when entry like '"%"' then replace(substr(entry, 2, length(entry) - 2), '""', '"')
    else lower(entry)
  end as name from path
)
select s.nspname::text as name, has_schema_privilege(s.oid, 'usage') as usable
  from named join pg_namespace s on s.nspname = named.name
 where exists (select 1 from pg_class c where c.relnamespace = s.oid and c.relname = 'accounting_ledgers' and c.relkind = 'r')
 order by named.n limit 1
