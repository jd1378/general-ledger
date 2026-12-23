-- Everything the accounting schema consists of, one line per object: run on a schema the PHP package created, this gave
-- schema_postgres.txt; run on ours it must give the same.
with tables as (
  select c.oid, c.relname from pg_class c where c.relnamespace = current_schema()::regnamespace and c.relkind in ('r', 'v') and c.relname like 'accounting\_%'
), objects(kind, name, definition) as (
  select 'column', t.relname || '.' || lpad(a.attnum::text, 2, '0') || ' ' || a.attname,
         format_type(a.atttypid, a.atttypmod) || case when a.attnotnull then ' not null' else '' end
         || coalesce(' default ' || pg_get_expr(d.adbin, d.adrelid), '')
         || case when a.attcollation <> ty.typcollation then ' collate ' || a.attcollation::regcollation else '' end
    from tables t join pg_attribute a on a.attrelid = t.oid and a.attnum > 0 and not a.attisdropped
    join pg_type ty on ty.oid = a.atttypid left join pg_attrdef d on d.adrelid = t.oid and d.adnum = a.attnum
  union all
  select 'constraint', t.relname || '.' || c.conname, pg_get_constraintdef(c.oid)
         || case when c.condeferrable then ' deferrable' else '' end || case when c.convalidated then '' else ' not valid' end
    from tables t join pg_constraint c on c.conrelid = t.oid where c.contype <> 'n' and c.contype <> 't'
  union all
  select 'index', t.relname || '.' || i.indexrelid::regclass, pg_get_indexdef(i.indexrelid)
    from tables t join pg_index i on i.indrelid = t.oid
  union all
  select 'trigger', t.relname || '.' || g.tgname, pg_get_triggerdef(g.oid) || ' enabled ' || g.tgenabled::text
    from tables t join pg_trigger g on g.tgrelid = t.oid where not g.tgisinternal
  union all
  select 'function', p.oid::regprocedure::text, pg_get_functiondef(p.oid)
    from pg_proc p where p.pronamespace = current_schema()::regnamespace and p.proname like 'accounting\_%'
  union all
  -- PostgreSQL 16 stopped printing the table alias where only one table is in scope.
  select 'view', v.relname, replace(pg_get_viewdef(v.oid), 't.', '') from tables v join pg_class c on c.oid = v.oid where c.relkind = 'v'
  union all
  select 'sequence', c.relname, format_type(s.seqtypid, null) || ' ' || s.seqstart || ' ' || s.seqincrement || ' ' || s.seqmax || ' ' || s.seqcycle
    from pg_class c join pg_sequence s on s.seqrelid = c.oid where c.relnamespace = current_schema()::regnamespace and c.relname like 'accounting\_%'
)
select kind || ' ' || replace(name, current_schema() || '.', '') || ': '
       || replace(replace(definition, current_schema() || '.', ''), '''' || current_schema() || '''', '<schema>') as line
  from objects order by (kind || ' ' || replace(name, current_schema() || '.', '')) collate "C"
