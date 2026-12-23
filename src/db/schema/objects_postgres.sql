with tables as (
  select c.oid, c.relname, c.relkind from pg_class c
   where c.relnamespace = current_schema()::regnamespace and c.relkind in ('r', 'v') and c.relname like 'accounting\_%'
)
select 'table ' || relname as object from tables where relkind = 'r'
union all select 'view ' || relname from tables where relkind = 'v'
union all select 'column ' || t.relname || '.' || a.attname from tables t join pg_attribute a on a.attrelid = t.oid and a.attnum > 0 and not a.attisdropped
union all select 'constraint ' || t.relname || '.' || c.conname from tables t join pg_constraint c on c.conrelid = t.oid where c.contype in ('c', 'f', 'p', 'u')
union all select 'index ' || t.relname || '.' || c.relname from tables t join pg_index i on i.indrelid = t.oid join pg_class c on c.oid = i.indexrelid
union all select 'trigger ' || t.relname || '.' || g.tgname from tables t join pg_trigger g on g.tgrelid = t.oid where not g.tgisinternal
union all select 'function ' || p.proname from pg_proc p where p.pronamespace = current_schema()::regnamespace and p.proname like 'accounting\_%'
