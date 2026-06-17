<?php
/**
 * Plugin Name: WP Pond Magic Login
 * Description: Single-use admin login links for local development. Installed by WP Pond.
 *
 * The tool mints a token with, e.g.:
 *   wp eval "set_transient('wppond_magic_<token>', <user_id>, 300);"
 * then opens  https://<site>.local/?wppond_magic=<token>
 */

if (!defined('ABSPATH')) {
    exit;
}

add_action('init', function () {
    if (empty($_GET['wppond_magic'])) {
        return;
    }

    $token = preg_replace('/[^a-f0-9]/', '', (string) $_GET['wppond_magic']);
    if ($token === '') {
        return;
    }

    $key = 'wppond_magic_' . $token;
    $uid = get_transient($key);
    if ($uid === false) {
        wp_die('This login link has expired or was already used.', 'WP Pond', ['response' => 403]);
    }

    delete_transient($key); // single use

    $user = get_user_by('id', (int) $uid);
    if (!$user) {
        wp_die('Unknown user.', 'WP Pond', ['response' => 403]);
    }

    wp_set_current_user($user->ID);
    wp_set_auth_cookie($user->ID, true);
    wp_safe_redirect(admin_url());
    exit;
});
