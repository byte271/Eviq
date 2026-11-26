# Databases

## Connect

| Engine | CLI | Python |
|---|---|---|
| SQLite | `sqlite3 file.db` (`.tables`, `.schema t`, `.mode box`) | `sqlite3` (standard library) |
| Postgres | `psql "$DATABASE_URL"` (`\dt`, `\d t`, `\x`) | `psycopg` |
| MySQL | `mysql -h H -u U -p DB` (`SHOW TABLES; DESCRIBE t;`) | `mysqlclient`, `pymysql` |

Credentials come from the environment or the project's config, never from the chat.

## Read safely

- Start with the schema and row counts; `LIMIT` every exploratory query.
- `EXPLAIN` (Postgres: `EXPLAIN (ANALYZE, BUFFERS)` only on a copy or a read replica if it is slow).
- Use parameters, never string formatting, for values.

## Change safely

1. Know which database you are on (`SELECT current_database()`, the host). Never assume dev.
2. Back up first: `sqlite3 db ".backup db.bak"`, `pg_dump -Fc DB > db.dump`, `mysqldump DB > db.sql`.
3. Run changes in a transaction; check the affected row count before `COMMIT`.
4. Schema changes go through the project's migration tool (Alembic, Prisma, Django, Rails, sqlx,
   Flyway...), with a down migration when the tool supports it.
5. Ask before anything destructive (`DROP`, `TRUNCATE`, `DELETE` without a narrow `WHERE`).

## Indexes and speed

Find the slow query, `EXPLAIN` it, add the narrowest index that serves it, measure again.
