@{
    Severity = @('Error', 'Warning')
    # Standalone console output, handler signatures, positional DSL and existing public names.
    ExcludeRules = @(
        'PSAvoidUsingWriteHost', 'PSAvoidUsingPositionalParameters', 'PSReviewUnusedParameter',
        'PSUseSingularNouns', 'PSUseShouldProcessForStateChangingFunctions',
        'PSUseDeclaredVarsMoreThanAssignments'
    )
}
