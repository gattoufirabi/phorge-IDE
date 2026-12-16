<?php

namespace App\Http\Controllers;

use App\Models\User;

class UserController
{
    public function index()
    {
        // Ctrl+click the view name or the config key to jump there.
        return view('users.index', [
            'users' => User::all(),
            'title' => config('app.name'),
            'greeting' => __('messages.welcome'),
        ]);
    }

    public function show(User $user)
    {
        return view('users.index', ['users' => [$user]]);
    }

    public function store()
    {
        // Ctrl+click the route name to open its controller action.
        return redirect()->route('users.index');
    }
}
