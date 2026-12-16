<?php
/**
 * Plugin Name: Phorge Demo
 * Description: Hooks for trying Phorge's WordPress support (Framework panel: Alt+6).
 * Version: 1.0.0
 */

defined('ABSPATH') || exit;

require __DIR__ . '/includes/titles.php';

add_action('init', 'phorge_demo_register_types');
add_action('wp_enqueue_scripts', 'phorge_demo_assets');

function phorge_demo_register_types(): void
{
    register_post_type('book', ['public' => true, 'label' => 'Books']);
    // Ctrl+click a hook name to list everywhere it is registered or fired.
    do_action('phorge_demo_types_registered');
}

function phorge_demo_assets(): void
{
    wp_enqueue_style('phorge-demo', plugins_url('style.css', __FILE__));
}
