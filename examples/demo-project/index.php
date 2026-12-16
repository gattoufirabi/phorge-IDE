<?php

declare(strict_types=1);

require __DIR__ . '/src/Model/User.php';

use App\Model\User;

function main(): void
{
    $user = new User('Ada', 'ada@example.com');
    echo $user->greet() . PHP_EOL;
}

main();
