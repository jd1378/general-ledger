<?php

declare(strict_types=1);

namespace Compat;

use Illuminate\Database\Eloquent\Model;

/** Stands for any model of an application: only its morph type and key matter to the package. */
final class Ref extends Model
{
    public $incrementing = false;

    public $timestamps = false;

    protected $keyType = 'string';

    protected $guarded = [];

    private string $morph = '';

    /** @param  array{0: string, 1: string}|null  $ref */
    public static function make(?array $ref): ?self
    {
        if ($ref === null) {
            return null;
        }
        $model = new self();
        $model->morph = $ref[0];
        $model->setRawAttributes(['id' => $ref[1]], true);
        $model->exists = true;

        return $model;
    }

    public function getMorphClass(): string
    {
        return $this->morph;
    }
}
