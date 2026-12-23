with books as (
  select oid from pg_namespace where nspname = $1
), tables as (
  select c.oid, c.relname, c.relkind from pg_class c
   where c.relnamespace = (select oid from books) and c.relkind in ('r', 'v') and c.relname like 'accounting\_%'
)
select 'table ' || relname as object from tables where relkind = 'r'
union all select 'view ' || relname from tables where relkind = 'v'
union all select 'column ' || t.relname || '.' || a.attname from tables t join pg_attribute a on a.attrelid = t.oid and a.attnum > 0 and not a.attisdropped
union all select 'constraint ' || t.relname || '.' || c.conname from tables t join pg_constraint c on c.conrelid = t.oid where c.contype in ('c', 'f', 'p', 'u')
  -- a foreign key is as good as the triggers behind it
  and not exists (select 1 from pg_trigger g where g.tgconstraint = c.oid and g.tgenabled not in ('O', 'A'))
union all select 'index ' || t.relname || '.' || c.relname from tables t join pg_index i on i.indrelid = t.oid join pg_class c on c.oid = i.indexrelid
union all select 'trigger ' || t.relname || '.' || g.tgname from tables t join pg_trigger g on g.tgrelid = t.oid where not g.tgisinternal and g.tgenabled in ('O', 'A')
union all select 'function ' || p.proname from pg_proc p where p.pronamespace = (select oid from books) and p.proname like 'accounting\_%'
