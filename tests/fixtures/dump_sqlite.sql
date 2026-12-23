-- As dump_postgres.sql: SQLite keeps the statements that created the schema.
select type || ' ' || name || ' on ' || tbl_name || ': ' || coalesce(sql, '') as line
  from sqlite_master where name like '%accounting\_%' escape '\' order by type, name
