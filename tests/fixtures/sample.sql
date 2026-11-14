-- Postgres schema used by the golden test.
CREATE TABLE IF NOT EXISTS public.users (
  id bigserial PRIMARY KEY,
  "Display Name" text NOT NULL,
  updated_at timestamptz
);

CREATE TABLE "Order Items" (id int, user_id bigint REFERENCES public.users (id));

CREATE OR REPLACE FUNCTION app.touch_updated() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
  IF NEW.id IS NULL THEN
    RAISE EXCEPTION 'missing id';
  END IF;
  NEW.updated_at := now();
  RETURN NEW;
END;
$$;

CREATE FUNCTION add_numbers(a int, b int) RETURNS int AS $$ SELECT a + b $$ LANGUAGE sql;

CREATE OR REPLACE PROCEDURE app.archive(days int)
LANGUAGE plpgsql AS $$
BEGIN
  DELETE FROM public.users WHERE id < days;
END;
$$;

CREATE VIEW active_users AS SELECT * FROM public.users;

CREATE MATERIALIZED VIEW IF NOT EXISTS app.user_stats AS
  SELECT count(*) AS total FROM public.users;

CREATE UNIQUE INDEX IF NOT EXISTS users_name_idx ON public.users (lower("Display Name"));

CREATE INDEX order_items_user_idx ON "Order Items" (user_id);

CREATE TYPE mood AS ENUM ('sad', 'ok', 'happy');

CREATE TYPE app.pair AS (a int, b text);
