-- Ctrl+Enter runs the statement at the caret (Database panel: Alt+3).
SELECT u.name, COUNT(p.id) AS posts
FROM users u
LEFT JOIN posts p ON p.user_id = u.id
GROUP BY u.id
ORDER BY posts DESC;

SELECT * FROM posts WHERE published = 1;
