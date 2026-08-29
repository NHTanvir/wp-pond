<?php
/**
 * Plugin Name: WP Pond Magic Login
 * Description: Single-use admin login links for local development. Installed by WP Pond.
 *
 * The tool mints a token with, e.g.:
 *   wp eval "set_transient('wppond_magic_<token>', <user_id>, 300);"
 * then opens  https://<site>.local/?wppond_magic=<token>
 *
 * Deliberately written for PHP 5.2: a named function rather than a closure
 * (5.3+) and array() rather than [] (5.4+), so this parses on every PHP a site
 * can be created with. A parse error here is fatal for the whole site, since
 * mu-plugins load on every request.
 */

if (!defined('ABSPATH')) {
    exit;
}

function wppond_magic_login_handler() {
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
        wp_die('This login link has expired or was already used.', 'WP Pond', array('response' => 403));
    }

    delete_transient($key); // single use

    $user = get_user_by('id', (int) $uid);
    if (!$user) {
        wp_die('Unknown user.', 'WP Pond', array('response' => 403));
    }

    wp_set_current_user($user->ID);
    wp_set_auth_cookie($user->ID, true);
    wp_safe_redirect(admin_url());
    exit;
}

add_action('init', 'wppond_magic_login_handler');
