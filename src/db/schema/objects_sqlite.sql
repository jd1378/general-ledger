select type || ' ' || name as object from sqlite_master where name like 'accounting\_%' escape '\'
union all select 'column ' || m.name || '.' || c.name from sqlite_master m join pragma_table_info(m.name) c
 where m.type in ('table', 'view') and m.name like 'accounting\_%' escape '\'
