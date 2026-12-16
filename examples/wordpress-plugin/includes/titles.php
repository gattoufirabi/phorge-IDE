<?php

add_filter('the_title', 'phorge_demo_title', 10, 2);
add_action('phorge_demo_types_registered', function () {
    error_log('types registered');
});

function phorge_demo_title(string $title, int $id): string
{
    return apply_filters('phorge_demo_title', '📚 ' . $title, $id);
}
