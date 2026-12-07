-- Run with psql -XqAt -v ON_ERROR_STOP=1 against the legacy database.
-- Keep each explicit chat association and the original prompt definition text.
-- No fallback, user, or memory tables are part of this export.
SELECT json_build_object(
    'aliases', COALESCE(json_agg(
        json_build_object(
            'chat_id', chat."ChatExternalId",
            'name', command."Name",
            'kind', 'prompt',
            'description', command."Description",
            'personality', command."Personality"
        ) ORDER BY chat."ChatExternalId", command."Name", command."Id"
    ), '[]'::json)
)
FROM "PhantomCommands" AS command
JOIN "PhantomCommandChats" AS chat ON chat."PhantomCommandId" = command."Id";
